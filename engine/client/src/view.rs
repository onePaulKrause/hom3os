//! Layout and drawing of view trees. Line-for-line port of model/nfe_model.py
//! (block, paint, draw_cards, render, keyboard). Same integers, same order of
//! drawing, same hit regions: tools/compare.py compares pixels with the model.

use crate::text::{ascent, kind_of, line_h, size_of, Style};
use crate::gfx::{dp, ellipsize, scr_h, scr_w, text_w, wrap, Canvas};
use crate::json::Value;
use crate::theme::{Theme, THEMES};

pub const BAR_H_BASE: i32 = 64;
#[inline]
pub fn dp_bar_h() -> i32 {
    dp(BAR_H_BASE)
}

/// The height the app's page was last shown in (the screen under the engine's bar), px: the
/// page's scripts are told it as their window's height.
static PAGE_VIEW_H: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

pub fn page_view_h() -> i32 {
    match PAGE_VIEW_H.load(std::sync::atomic::Ordering::Relaxed) {
        v if v > 0 => v,
        _ => (scr_h() - BAND - dp_bar_h()).max(1),
    }
}
/// The panel's top 24 px are HOM3OS's system band: touches there never reach
/// the client, so nothing of ours lives there; a small handle hints at the drag-down.
pub const BAND: i32 = 24;
pub const PAD_BASE: i32 = 16;
#[inline]
pub fn dp_pad() -> i32 {
    dp(PAD_BASE)
}
pub const GAP_BASE: i32 = 12;
#[inline]
pub fn dp_gap() -> i32 {
    dp(GAP_BASE)
}
pub const CARD_PAD_BASE: i32 = 16;
#[inline]
pub fn dp_card_pad() -> i32 {
    dp(CARD_PAD_BASE)
}
pub const BTN_H_BASE: i32 = 56;
#[inline]
pub fn dp_btn_h() -> i32 {
    dp(BTN_H_BASE)
}
pub const FIELD_H_BASE: i32 = 56;
#[inline]
pub fn dp_field_h() -> i32 {
    dp(FIELD_H_BASE)
}
pub const RADIUS_BASE: i32 = 10;
#[inline]
pub fn dp_radius() -> i32 {
    dp(RADIUS_BASE)
}
pub const KB_H_BASE: i32 = 400;
#[inline]
pub fn dp_kb_h() -> i32 {
    dp(KB_H_BASE)
}
pub const TOAST_H_BASE: i32 = 56;
#[inline]
pub fn dp_toast_h() -> i32 {
    dp(TOAST_H_BASE)
}
pub const NAV_H_BASE: i32 = 48;
#[inline]
pub fn dp_nav_h() -> i32 {
    dp(NAV_H_BASE)
}

#[derive(Clone, Debug)]
pub enum Action {
    /// open the file chooser for a file input
    Pick { name: String },
    Go(String),
    Post { path: String, d: Option<Value> },
    Api { path: String, json: Option<Value>, next: Option<String>, enc: Option<String> },
    Focus { name: String, secret: bool, num: bool },
    Toggle { name: String, post: Option<String>, d: Option<Value>, send: Option<Value> },
    Select { name: String, opts: Vec<Option<String>>, post: Option<String>, d: Option<Value> },
    /// submit the page's form `form` (its fields carry f = form), with the button's own name/value
    Submit { form: String, bn: Option<String>, bv: Option<String> },
    /// what a page's own handler would post: one or more steps (action, method, enc, vals
    /// with "$field" references, where to go afterwards), read from its fetch() calls
    Send { steps: Value, confirm: Option<String> },
    /// an HTMX tab: the partial at `url` replaces the content of the node with id `target`
    Swap { url: String, target: String, mode: String },
    Key(String),
    Back,
    /// the box a canvas game is drawn in (the engine's game host draws it; touches go to it)
    Game,
    /// a page button a game listens to (Start, Restart): a click for the game
    GameClick(String),
    /// a tap on an element the page's own scripts handle (page mode with JavaScript)
    JsClick(String),
    /// a strip that scrolls sideways (overflow-x): a sideways drag over it moves it up to max
    ScrollX { key: String, max: i32 },
    /// a box of the page that scrolls down inside itself: a drag over it moves it, not the page
    ScrollY { key: String, max: i32 },
    /// words of a page's line that are a link or that its scripts listen on, as the page marked
    /// them: made the page's own target once it is laid out (never reaches the app)
    PageRun(String),
    /// a slider (input type range): a finger on it sets its value where it is along it, from
    /// min to max in steps (0: any); its name ("js:N" for a page running its own scripts)
    Range { name: String, min: f64, max: f64, step: f64 },
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub act: Action,
    /// what was tapped (a label or a field name), for scripts and logs; never a value
    pub tag: String,
}

/// What the client remembers about the screen (the model's state dict).
#[derive(Clone, Debug, Default)]
pub struct State {
    pub theme: usize,
    pub scroll: i32,
    /// how far each sideways scroller on the page has been scrolled (by its selector)
    pub scroll_x: Vec<(String, i32)>,
    pub focus: String,
    pub kb_pin: bool,
    pub shift: bool,
    pub fields: Vec<(String, String)>,
    pub toggles: Vec<(String, bool)>,
    pub selects: Vec<(String, String)>,
    pub toast: String,
    pub back: bool,
    /// a USB keyboard is attached (/dev/hom3/usb): no on-screen keyboard
    pub hw_kb: bool,
    /// files chosen for file inputs: (input name, path on a USB stick)
    pub files: Vec<(String, String)>,
    /// the wallpaper behind every page (at the panel's size), if there is one
    pub wall: Option<std::sync::Arc<crate::gfx::Wall>>,
    /// the touch panel's own view (not the monitor's copy of it): where its page's elements
    /// land is kept for the page's scripts
    pub geom: bool,
    /// a page shown in a frame of another page (an iframe): its box is the whole screen it
    /// has, with none of the engine's own bands, bar, keyboard or messages
    pub framed: bool,
    /// what is pinned to the screen is drawn this much higher: the keyboard is up for a field
    /// in it (a frame's in a corner panel) that it would cover, as a phone's browser moves its
    /// view up over the keyboard
    pub lift: i32,
}

thread_local! {
    /// where the elements of the pages drawn lately landed, by their picture's key
    static GEOMS: std::cell::RefCell<Vec<(u64, std::rc::Rc<crate::layout::Geom>)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// the page the panel shows now: its picture's key, and where its view starts on the screen
    static SHOWN: std::cell::RefCell<Option<(u64, i32, i32)>> = const { std::cell::RefCell::new(None) };
}

/// What the view keeps about the page it is drawing and running, for one client: a page in a
/// frame (an iframe) keeps its own here while the page around it is drawn and run, and has it
/// put back while it is (`slot_swap` in, then out again).
pub struct Slot {
    shown: Option<(u64, i32, i32)>,
    cur: String,
    rows: (i32, i32),
    drawn: u64,
}

impl Default for Slot {
    fn default() -> Slot {
        Slot { shown: None, cur: String::new(), rows: (0, i32::MAX), drawn: 0 }
    }
}

/// The view's page state and the slot's change places.
pub fn slot_swap(s: &mut Slot) {
    SHOWN.with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut s.shown));
    CUR_PAGE.with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut s.cur));
    VIEW_ROWS.with(|v| s.rows = v.replace(s.rows));
    DRAWN.with(|v| s.drawn = v.replace(s.drawn));
}

/// The geometry of the page the panel shows: its picture's key (a new key is a new layout), where
/// each element landed, and where the page's view starts on the screen.
pub fn shown_geom() -> Option<(u64, std::rc::Rc<crate::layout::Geom>, i32, i32)> {
    let (key, x, y) = SHOWN.with(|s| *s.borrow())?;
    let g = GEOMS.with(|g| g.borrow().iter().find(|e| e.0 == key).map(|e| e.1.clone()))?;
    Some((key, g, x, y))
}

/// No page is shown (another screen has the panel): nothing to measure.
pub fn forget_geom() {
    SHOWN.with(|s| *s.borrow_mut() = None);
}

/// Every page picture kept, and where their elements landed, forgotten (the web window closed:
/// nothing of what it showed stays in memory).
pub fn forget_pages() {
    // a layout of the window's page still being made comes back first, then goes with the rest
    pages_wait(3000);
    PAGES.with(|p| p.borrow_mut().clear());
    GEOMS.with(|g| g.borrow_mut().clear());
    SHOWN.with(|s| *s.borrow_mut() = None);
}

impl State {
    pub fn file(&self, name: &str) -> Option<&str> {
        self.files.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn set_file(&mut self, name: &str, path: &str) {
        self.files.retain(|(k, _)| k != name);
        self.files.push((name.to_string(), path.to_string()));
    }

    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    pub fn set_field(&mut self, name: &str, v: String) {
        self.fields.retain(|(k, _)| k != name);
        self.fields.push((name.to_string(), v));
    }
    pub fn toggle(&self, name: &str) -> Option<bool> {
        self.toggles.iter().rev().find(|(k, _)| k == name).map(|(_, v)| *v)
    }
    pub fn set_toggle(&mut self, name: &str, v: bool) {
        self.toggles.retain(|(k, _)| k != name);
        self.toggles.push((name.to_string(), v));
    }
    pub fn select(&self, name: &str) -> Option<&str> {
        self.selects.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    pub fn set_select(&mut self, name: &str, v: String) {
        self.selects.retain(|(k, _)| k != name);
        self.selects.push((name.to_string(), v));
    }
}

pub fn theme_index(name: Option<&str>, default: usize) -> usize {
    if let Some(n) = name {
        let n = n.trim().to_lowercase();
        for (i, t) in THEMES.iter().enumerate() {
            if t.name.to_lowercase() == n {
                return i;
            }
        }
    }
    default
}

fn style_font(s: &str) -> Style {
    match s {
        "h1" => Style::Title,
        "mono" => Style::Mono,
        "muted" | "dim" | "head" => Style::Small,
        _ => Style::Ui,
    }
}

fn s_color(t: &Theme, s: &str) -> u32 {
    match s {
        "accent" | "h2" | "primary" | "ok" => t.accent,
        "warn" | "bad" => t.warn,
        "sub" | "muted" | "dim" | "head" => t.dim,
        _ => t.text,
    }
}

fn num(n: &Value, k: &str, default: i64) -> i64 {
    n.int(k).unwrap_or(default)
}

fn kids(n: &Value) -> Vec<&Value> {
    // hidden form values are carried for submits, never laid out
    n.arr("c").iter().filter(|c| c.is_obj() && c.sd("t") != "hidden").collect()
}

pub fn act_of(n: &Value) -> Option<Action> {
    if let Some(id) = n.s("gclick") {
        return Some(Action::GameClick(id.to_string()));
    }
    if let Some(p) = n.s("go") {
        return Some(Action::Go(p.to_string()));
    }
    if let Some(sw) = n.get("swap") {
        if let (Some(u), Some(t)) = (sw.s("url"), sw.s("target")) {
            return Some(Action::Swap { url: u.to_string(), target: t.to_string(), mode: sw.s("mode").unwrap_or("innerHTML").to_string() });
        }
    }
    if let Some(p) = n.s("post") {
        return Some(Action::Post { path: p.to_string(), d: n.get("d").cloned() });
    }
    if let Some(p) = n.s("api") {
        return Some(Action::Api {
            path: p.to_string(),
            json: n.get("json").cloned(),
            next: n.s("next").map(|s| s.to_string()),
            enc: n.s("enc").map(|s| s.to_string()),
        });
    }
    if let Some(f) = n.s("submit") {
        return Some(Action::Submit {
            form: f.to_string(),
            bn: n.s("bn").map(|s| s.to_string()),
            bv: n.s("bv").map(|s| s.to_string()),
        });
    }
    if let Some(sd) = n.get("send") {
        let ok = match sd {
            Value::Obj(_) => sd.s("action").is_some(),
            Value::Arr(a) => !a.is_empty() && a.iter().all(|x| x.s("action").is_some()),
            _ => false,
        };
        if ok {
            return Some(Action::Send { steps: sd.clone(), confirm: n.s("confirm").map(|s| s.to_string()) });
        }
    }
    None
}

pub struct Ctx<'a> {
    pub cv: &'a mut Canvas,
    pub t: &'static Theme,
    pub st: &'a State,
    pub draw: bool,
    pub hits: Vec<Hit>,
    pub scroll: i32,
    /// the colour under what is being drawn (page, or the card around it)
    pub bg: u32,
    /// the page's own text colour (or the theme's)
    pub fg: u32,
    /// the page brought its own styles: its text colours replace the theme's text roles
    pub styled: bool,
}

/// Two colours this far apart in luminance (0..255) read as text on background.
pub const READABLE: i32 = 70;

/// "#rrggbb" under a node's "st" (the page's own styles), as 0xRRGGBB.
pub fn st_color(n: &Value, key: &str) -> Option<u32> {
    let s = n.get("st")?.s(key)?;
    let h = s.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    u32::from_str_radix(h, 16).ok()
}

fn st_int(n: &Value, key: &str) -> Option<i64> {
    n.get("st")?.int(key)
}

pub fn luma(c: u32) -> i32 {
    (((c >> 16) & 255) as i32 * 299 + ((c >> 8) & 255) as i32 * 587 + (c & 255) as i32 * 114) / 1000
}

/// A page colour is used only where it stays legible.
pub fn readable(fg: u32, bg: u32) -> bool {
    (luma(fg) - luma(bg)).abs() >= READABLE
}

/// A node's text style: the page's own size, weight, family and slant when it gives them.
fn node_font(n: &Value, base: Style) -> Style {
    let fs = st_int(n, "fs");
    // a page's size in 64ths of a px: its text set as a browser sets it (text::Style::Fr)
    let fz = st_int(n, "fz");
    let fw = st_int(n, "fw");
    let ff = st_int(n, "ff");
    let it = st_int(n, "it");
    if fs.is_none() && fz.is_none() && fw.is_none() && ff.is_none() && it.is_none() {
        return base;
    }
    let max64 = crate::text::MAX_TEXT_PX as i64 * 64;
    if let Some(z) = fz {
        // a page's run or block gives its whole face (family, weight, slant): what it leaves
        // out is the plain face, not that of the text holding it
        let kind = crate::text::kind_for(fw.unwrap_or(400) >= 600, ff.unwrap_or(0).clamp(0, 2) as u8, it.unwrap_or(0) != 0);
        return Style::Fr(kind, z.clamp(9 * 64, max64) as u16);
    }
    let size = fs.map(|v| v.max(9).min(crate::text::MAX_TEXT_PX as i64) as u16).unwrap_or(size_of(base) as u16);
    let kind = if ff.is_some() || it.is_some() {
        crate::text::kind_for(fw.unwrap_or(400) >= 600, ff.unwrap_or(0).max(0).min(2) as u8, it.unwrap_or(0) != 0)
    } else if fw.unwrap_or(400) >= 600 {
        1
    } else if kind_of(base) == 2 {
        2
    } else if fw.is_some() {
        0
    } else {
        kind_of(base)
    };
    match base {
        Style::Fr(_, z) if fs.is_none() => Style::Fr(kind, z),
        _ => Style::Px(kind, size),
    }
}

/// A page gradient: (first stop, last stop, vertical).
fn st_grad(n: &Value) -> Option<(u32, u32, bool)> {
    let a = st_color(n, "g1")?;
    let b = st_color(n, "g2")?;
    let hz = n.get("st").map(|v| v.sd("gd") == "h").unwrap_or(false);
    Some((a, b, !hz))
}

/// A paragraph of styled runs (bold, coloured spans, links inside the sentence): words wrap
/// across runs, each line takes its tallest run, runs sit on one baseline, linked runs are
/// tappable. Model: nfe_model.rich_text.
/// What a tap on linked words does: the page's own target (a page's line), or the view's link.
fn run_act(r: &Value) -> Action {
    match r.s("h3") {
        Some(h3) => Action::PageRun(h3.to_string()),
        None => Action::Go(r.sd("go").to_string()),
    }
}

thread_local! {
    /// how far under its top the first line of the text rich_text laid out last has its baseline
    static FIRST_LA: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
    /// and its last line
    static LAST_LA: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
    /// the same exactly (64ths of a px past the y it was given, its exact top's fraction in)
    static FIRST_B64: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    static LAST_B64: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    /// handed to the next rich_text: how far past the y it is given its exact top is (64ths of
    /// a px, -32..32); from the last one: its exact height (64ths)
    static RICH_REM: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    static RICH_H64: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    /// where rich_text put the boxes among its words (the box's number, x, y of its top, how far
    /// past that its exact top is in 64ths of a px), for the caller to lay them out there
    static ATOMS_AT: std::cell::RefCell<Vec<(usize, i32, i32, i64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The first line's baseline (px under the text's top) of the text rich_text laid out last: a
/// row that sets its boxes on one baseline asks right after measuring one.
pub fn last_first_base() -> i32 {
    FIRST_LA.with(|c| c.get())
}

/// The last line's baseline (px under the text's top) of the text rich_text laid out last (an
/// inline block stands on its last line).
pub fn last_line_base() -> i32 {
    LAST_LA.with(|c| c.get())
}

/// last_first_base and last_line_base exactly: 64ths of a px past the y rich_text was given
/// (what a line an inline block stands in measures it by, as a browser does).
pub fn last_bases64() -> (i64, i64) {
    (FIRST_B64.with(|c| c.get()), LAST_B64.with(|c| c.get()))
}

/// The next rich_text starts this far (64ths of a px, -32..32) past the y it is given: its
/// lines' tops are rounded from there, as a browser places them.
pub fn set_rich_rem(r: i64) {
    RICH_REM.with(|c| c.set(r));
}

/// The exact height (64ths of a px) of the text rich_text laid out last.
pub fn rich_h64() -> i64 {
    RICH_H64.with(|c| c.get())
}

/// Where the last rich_text put the boxes among its words: (the box's number, x, top, how far
/// past it the exact top is: 64ths of a px, -32..32).
pub fn atoms_take() -> Vec<(usize, i32, i32, i64)> {
    ATOMS_AT.with(|a| std::mem::take(&mut *a.borrow_mut()))
}

/// The character that stands for a box among the words of a run (U+FFFC, as browsers use it).
pub const OBJ: char = '\u{fffc}';

/// vertical-align of a box among words: on the baseline (its own baseline raised by `ab`'s
/// share), its middle at the middle of the text's small letters, or at the line's or the
/// text's top or bottom.
pub const VA_BASELINE: i64 = 0;
pub const VA_MIDDLE: i64 = 1;
pub const VA_TOP: i64 = 2;
pub const VA_BOTTOM: i64 = 3;
pub const VA_TEXT_TOP: i64 = 4;
pub const VA_TEXT_BOTTOM: i64 = 5;

/// An inline element's own box among its words, as a run carries it ("dx", layout.rs Deco).
struct Dx {
    id: i64,
    pre: i64,
    post: i64,
    ml: i32,
    mr: i32,
    bg: Option<u32>,
    bd: Option<u32>,
    bw: [i32; 4],
    r: i32,
    pt: i32,
    pb: i32,
    /// its face: what its background covers above and below the baseline
    f: Style,
}

impl Dx {
    fn of(d: &Value, base: Style) -> Dx {
        let wrap = crate::json::obj(vec![("st", d.clone())]);
        let int = |k: &str| d.int(k).unwrap_or(0);
        let bw: Vec<i32> = d.arr("bw").iter().map(|v| if let Value::Int(i) = v { (*i).max(0) as i32 } else { 0 }).collect();
        Dx {
            id: int("id"),
            pre: int("pre").max(0),
            post: int("post").max(0),
            ml: int("ml") as i32,
            mr: int("mr") as i32,
            bg: st_color(&wrap, "bg"),
            bd: st_color(&wrap, "bd"),
            bw: [bw.first().copied().unwrap_or(0), bw.get(1).copied().unwrap_or(0), bw.get(2).copied().unwrap_or(0), bw.get(3).copied().unwrap_or(0)],
            r: int("r").max(0) as i32,
            pt: int("pt") as i32,
            pb: int("pb") as i32,
            f: node_font(&wrap, base),
        }
    }

    /// Its background and border over x, y, w, h (the part of one line it covers).
    fn paint(&self, cv: &mut Canvas, x: i32, y: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let r = self.r.min(w / 2).min(h / 2).max(0);
        let edged = self.bw.iter().any(|v| *v > 0);
        match (self.bd, self.bg) {
            (Some(bd), Some(bg)) if edged => {
                cv.round_rect(x, y, w, h, r, bd);
                let (iw, ih) = (w - self.bw[1] - self.bw[3], h - self.bw[0] - self.bw[2]);
                if iw > 0 && ih > 0 {
                    cv.round_rect(x + self.bw[3], y + self.bw[0], iw, ih, (r - self.bw[0].max(self.bw[3])).max(0), bg);
                }
            }
            (Some(bd), None) if edged => {
                cv.fill(x, y, w, self.bw[0], bd);
                cv.fill(x, y + h - self.bw[2], w, self.bw[2], bd);
                cv.fill(x, y, self.bw[3], h, bd);
                cv.fill(x + w - self.bw[1], y, self.bw[1], h, bd);
            }
            (_, Some(bg)) => cv.round_rect(x, y, w, h, r, bg),
            _ => {}
        }
    }
}

/// Where text stands in a line height (lq, in 64ths of a px) given its face's ascent and descent
/// (whole px), as a browser sets it: half the leading above, rounded down to the whole pixel, the
/// rest below (Chromium's CalculateLeadingSpace; the half taken as a layout unit halves, toward
/// zero). (reach above the baseline, reach below it) in 64ths. Model: nfe_model.lead64.
pub fn lead64(lq: i64, a: i64, d: i64) -> (i64, i64) {
    let half = (lq - (a + d) * 64) / 2;
    let top = a * 64 + half.div_euclid(64) * 64;
    (top, lq - top)
}

pub fn rich_text(cx: &mut Ctx, n: &Value, runs: &[Value], x: i32, y: i32, w: i32) -> i32 {
    // its exact top past y (handed by the block it is in; none for the engine's own screens)
    let r0 = RICH_REM.with(|c| c.replace(0));
    let t = cx.t;
    let sy = y - cx.scroll;
    let st = n.sd("s");
    let base = node_font(n, style_font(st));
    let mut base_col = s_color(t, st);
    if base_col == t.text || cx.styled {
        base_col = cx.fg;
    }
    if let Some(c) = st_color(n, "fg") {
        if readable(c, cx.bg) {
            base_col = c;
        }
    }
    let fonts: Vec<Style> = runs.iter().map(|r| node_font(r, base)).collect();
    // a box among the words (a button, a picture, an inline block): one piece of its own width
    // that the line may break before or after (CSS Text: a soft wrap opportunity on both sides
    // of an atomic inline); its height, baseline and vertical-align say how the line stands
    // around it (both in 64ths of a px). The caller lays it out where it is put (atoms_take).
    let atom: Vec<Option<(i64, i64, i64, i64)>> = runs.iter().map(|r| r.int("aw").map(|aw| (aw, r.int("ah").unwrap_or(0), r.int("ab").unwrap_or(0), r.int("va").unwrap_or(VA_BASELINE)))).collect();
    ATOMS_AT.with(|a| a.borrow_mut().clear());
    // the inline element round a run's words with a box of its own to show ("dx"): its edges
    // before its first word and after its last, its background and border behind its words
    let dxs: Vec<Option<Dx>> = runs.iter().map(|r| r.get("dx").map(|d| Dx::of(d, base))).collect();
    let cols: Vec<u32> = runs
        .iter()
        .map(|r| {
            let dflt = if r.s("go").is_some() && readable(t.accent, cx.bg) { t.accent } else { base_col };
            st_color(r, "fg").filter(|c| readable(*c, cx.bg)).unwrap_or(dflt)
        })
        .collect();
    // how solid a run's colour is (255 unless "fa" says): wholly see-through, its words are not
    // drawn; partly, they are drawn so over what is under them
    let alphas: Vec<u32> = runs.iter().map(|r| st_int(r, "fa").map(|a| a.clamp(0, 255) as u32).unwrap_or(255)).collect();
    let clear: Vec<bool> = alphas.iter().map(|a| *a == 0).collect();
    // the white space a run keeps: pre-wrap (3) lets a line break after its spaces
    let wss: Vec<i64> = runs.iter().map(|r| r.int("ws").unwrap_or(0)).collect();
    // letter-spacing (64ths of a px) and the lines drawn with each run
    let lss: Vec<i32> = runs.iter().map(|r| st_int(r, "ls").unwrap_or(0) as i32).collect();
    // line height (px; 0: the font's own) of each run
    let lhs: Vec<i32> = runs.iter().map(|r| st_int(r, "lh").unwrap_or(0) as i32).collect();
    // the same in 64ths of a px: a page's own, as a browser keeps it (lines add up exactly)
    let lq: Vec<i64> = runs.iter().enumerate().map(|(i, r)| st_int(r, "lq").unwrap_or(lhs[i] as i64 * 64).max(0)).collect();
    // widths in 64ths of a px: exact, so a line's pieces add up to what its text was measured at
    let tw = |s: &str, ri: usize| -> i64 {
        match atom[ri] {
            Some((aw, ..)) => aw * 64,
            None => crate::text::width64(s, fonts[ri], lss[ri]),
        }
    };
    let w64 = w as i64 * 64;
    // words, each with its run and the run of the space before it (the space is the run's
    // it was written in: its font, its lines)
    let mut items: Vec<(String, usize, Option<usize>)> = Vec::new();
    // whether an item goes on from the one before it inside one word of one run (the word broke
    // after its hyphen): on one line, a browser kerns across the break
    let mut joins: Vec<bool> = Vec::new();
    let mut pending: Option<usize> = None;
    for (ri, r) in runs.iter().enumerate() {
        if atom[ri].is_some() {
            items.push((OBJ.to_string(), ri, pending));
            joins.push(false);
            pending = None;
            continue;
        }
        if st_int(r, "sr").is_some_and(|v| v > 0) {
            // an empty inline element ("sr"; 2 with a box across): a piece with no width of its
            // own (its box's edges, when it has one) whose face and line height stand in its
            // line, after the space before it (a line may break there), as a browser sets it
            items.push((String::new(), ri, pending));
            joins.push(false);
            pending = None;
            continue;
        }
        let mut word = String::new();
        let mut join_next = false;
        let chars: Vec<char> = r.sd("x").chars().collect();
        for (ci, &ch) in chars.iter().enumerate() {
            if ch == ' ' {
                if !word.is_empty() {
                    items.push((std::mem::take(&mut word), ri, pending));
                    joins.push(join_next);
                }
                join_next = false;
                pending = Some(ri);
            } else {
                word.push(ch); // a word may continue across runs with no space between them
                // pre-wrap: a line may break after the spaces it keeps (they stay on the line before)
                let kept_break = wss[ri] == 3 && ch == '\u{a0}' && chars.get(ci + 1).map(|c| *c != '\u{a0}').unwrap_or(false);
                if crate::text::breaks_after(&chars, ci) || kept_break {
                    // a line may break after a hyphen between letters or digits, as a browser's
                    // does (well-known, 2026-11-02); no space goes back when it does not
                    items.push((std::mem::take(&mut word), ri, pending));
                    joins.push(join_next);
                    join_next = true;
                    pending = None;
                }
            }
        }
        if !word.is_empty() {
            items.push((word, ri, pending));
            joins.push(join_next);
            pending = None;
        }
    }
    // an element's edges go with its first and last words (64ths of a px: before, after)
    let edges: Vec<(i64, i64)> = {
        let mut first: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
        let mut last: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
        for (i, (_, ri, _)) in items.iter().enumerate() {
            if let Some(d) = &dxs[*ri] {
                first.entry(d.id).or_insert(i);
                last.insert(d.id, i);
            }
        }
        items
            .iter()
            .enumerate()
            .map(|(i, (_, ri, _))| match &dxs[*ri] {
                Some(d) => (if first.get(&d.id) == Some(&i) { d.pre * 64 } else { 0 }, if last.get(&d.id) == Some(&i) { d.post * 64 } else { 0 }),
                None => (0, 0),
            })
            .collect()
    };
    let mut lines: Vec<Vec<(String, usize, i64, i64)>> = Vec::new();
    let mut cur: Vec<(String, usize, i64, i64)> = Vec::new();
    let mut cur_w = 0i64;
    // a page's text keeps a word too long for its line whole (it runs past the end) unless the
    // page lets it be cut; the engine's own screens cut it where it fits
    let keep_words = n.get("st").and_then(|v| v.int("kw")).unwrap_or(0) == 1;
    for (ii, (word, ri, sp)) in items.into_iter().enumerate() {
        let (pre, post) = edges[ii];
        let ww = pre + tw(&word, ri) + post;
        let sw = match sp {
            Some(si) if !cur.is_empty() => tw(" ", si),
            _ => 0,
        };
        // the rest of a word after its hyphen, on the line of the piece before it: kerned to it
        let jk = match cur.last() {
            Some((pw, pri, _, ppost)) if joins[ii] && sw == 0 && pre == 0 && *pri == ri && *ppost == 0 => crate::text::join_kern(pw, &word, fonts[ri]),
            _ => 0,
        };
        if !cur.is_empty() && cur_w + sw + ww + jk <= w64 {
            if sw > 0 {
                cur.push((" ".to_string(), sp.unwrap_or(ri), 0, 0));
                cur_w += sw;
            }
            cur.push((word, ri, pre + jk, post));
            cur_w += ww + jk;
            continue;
        }
        if !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
        }
        if ww <= w64 || word.chars().count() <= 1 || keep_words || pre > 0 || post > 0 {
            cur.push((word, ri, pre, post));
            cur_w = ww;
            continue;
        }
        let mut chars: Vec<char> = word.chars().collect();
        while !chars.is_empty() {
            let mut cut = 1usize;
            while cut < chars.len() {
                let next: String = chars[..cut + 1].iter().collect();
                if tw(&next, ri) <= w64 {
                    cut += 1;
                } else {
                    break;
                }
            }
            let piece: String = chars[..cut].iter().collect();
            chars = chars[cut..].to_vec();
            cur_w = tw(&piece, ri);
            cur.push((piece, ri, 0, 0));
            if !chars.is_empty() {
                lines.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    let ta = n.get("st").map(|v| v.sd("ta").to_string()).unwrap_or_default();
    // the words' own reach above and below the baseline: their line height's, half the leading
    // each side, or the face's own
    // in 64ths of a px: a line's height and where its baseline is come out of these exactly, and
    // each line's top, baseline and bottom are rounded to the pixel where they fall, as a browser
    // places its lines (a paragraph of lines 19.5 px apart is 19.5 px a line, not 20)
    let text_tb = |ri: usize| -> (i64, i64) {
        let f = fonts[ri];
        if lq[ri] > 0 {
            lead64(lq[ri], ascent(f) as i64, crate::text::descent(f) as i64)
        } else {
            let a = ascent(f) as i64 * 64;
            (a, line_h(f) as i64 * 64 - a)
        }
    };
    // a line with boxes in it stands on the block's own text (its face and line height, "slq"),
    // as a browser's line box stands on its strut: never less than one line of it
    let strut = {
        let slq = st_int(n, "slq").unwrap_or(st_int(n, "slh").unwrap_or(0) * 64).max(0);
        if slq > 0 {
            lead64(slq, ascent(base) as i64, crate::text::descent(base) as i64)
        } else {
            let a = ascent(base) as i64 * 64;
            (a, line_h(base) as i64 * 64 - a)
        }
    };
    // a box's reach above and below the baseline where its vertical-align puts it (64ths of a px)
    let atom_tb = |ah: i64, ab: i64, va: i64| -> (i64, i64) {
        match va {
            VA_MIDDLE => {
                // its middle half the small letters' height (half an em) over the baseline (to
                // the whole pixel)
                let t = (ah + (size_of(base) as i64 / 2) * 64 + 64).div_euclid(128) * 64;
                (t, ah - t)
            }
            VA_TEXT_TOP => (ascent(base) as i64 * 64, ah - ascent(base) as i64 * 64),
            VA_TEXT_BOTTOM => (ah - crate::text::descent(base) as i64 * 64, crate::text::descent(base) as i64 * 64),
            _ => (ab, ah - ab),
        }
    };
    // a page's block (its node carries the block's face, "fz"): every line stands on the strut
    let page = st_int(n, "fz").is_some();
    let mut h64: i64 = 0;
    for (li, line) in lines.iter().enumerate() {
        let boxed = line.iter().any(|(_, ri, _, _)| atom[*ri].is_some());
        let (lh64, la64) = if boxed {
            let (mut top, mut bot) = strut;
            for (_, ri, _, _) in line.iter() {
                let (t, b) = match atom[*ri] {
                    Some((_, ah, ab, va)) if va != VA_TOP && va != VA_BOTTOM => atom_tb(ah, ab, va),
                    Some(_) => continue,
                    None => text_tb(*ri),
                };
                top = top.max(t);
                bot = bot.max(b);
            }
            // a box set to the line's top hangs from it, one set to its bottom stands on it:
            // the line grows to hold the taller of them
            for (_, ri, _, _) in line.iter() {
                if let Some((_, ah, _, va)) = atom[*ri] {
                    if va == VA_TOP && ah > top + bot {
                        bot = ah - top;
                    } else if va == VA_BOTTOM && ah > top + bot {
                        top = ah - bot;
                    }
                }
            }
            (top + bot, top)
        } else if page || line.iter().any(|(_, ri, _, _)| lq[*ri] > 0) {
            // a line height the page gives: each run's text centred in it (half the leading
            // above, half below), the line as tall as what its runs reach above and below the
            // baseline; a page's line never less than its block's strut (small words alone on
            // a line take the block's whole line height, as a browser's do)
            let (mut top, mut bot) = if page { strut } else { (0i64, 0i64) };
            for (_, ri, _, _) in line.iter() {
                let (t, b) = text_tb(*ri);
                top = top.max(t);
                bot = bot.max(b);
            }
            (top + bot, top)
        } else {
            (
                line.iter().map(|(_, ri, _, _)| line_h(fonts[*ri])).max().unwrap_or(line_h(base)) as i64 * 64,
                line.iter().map(|(_, ri, _, _)| ascent(fonts[*ri])).max().unwrap_or(ascent(base)) as i64 * 64,
            )
        };
        // the line's top, its height and its baseline below its top, in whole pixels where they
        // fall (from the text's exact top)
        let h = crate::text::round64(r0 + h64);
        let lh = crate::text::round64(r0 + h64 + lh64) - h;
        let la = crate::text::round64(r0 + h64 + la64) - h;
        if li == 0 {
            FIRST_LA.with(|c| c.set(la));
            FIRST_B64.with(|c| c.set(r0 + h64 + la64));
        }
        LAST_LA.with(|c| c.set(h + la));
        LAST_B64.with(|c| c.set(r0 + h64 + la64));
        let lw = crate::text::ceil64(line.iter().map(|(s, ri, a, b)| a + tw(s, *ri) + b).sum::<i64>());
        let x0 = match ta.as_str() {
            "center" => x + (w - lw).max(0) / 2,
            "right" => x + (w - lw).max(0),
            _ => x,
        };
        // each piece at its exact place rounded to the pixel: (where its element's edge before
        // it starts, where its text starts, where its text ends, where its edge after it ends)
        let mut pen64 = x0 as i64 * 64;
        let at: Vec<(i32, i32, i32, i32)> = line
            .iter()
            .map(|(s, ri, pre, post)| {
                let o0 = crate::text::round64(pen64);
                pen64 += pre;
                let tx = crate::text::round64(pen64);
                pen64 += tw(s, *ri);
                let te = crate::text::round64(pen64);
                pen64 += post;
                (o0, tx, te, crate::text::round64(pen64))
            })
            .collect();
        if cx.draw {
            // the inline elements' own boxes behind the words: each one's part of this line,
            // from its left edge (or its first word on a line after its first) to its right edge
            // (or its last word on a line before its last), over its face's height
            let mut k = 0;
            while k < line.len() {
                let Some(d) = &dxs[line[k].1] else {
                    k += 1;
                    continue;
                };
                let mut e = k;
                while e + 1 < line.len() && dxs[line[e + 1].1].as_ref().map(|o| o.id) == Some(d.id) {
                    e += 1;
                }
                let left = if line[k].2 > 0 { at[k].0 + d.ml } else { at[k].1 };
                let right = if line[e].3 > 0 { at[e].3 - d.mr } else { at[e].2 };
                let base_y = sy + h + la;
                let top = base_y - ascent(d.f) - d.pt - d.bw[0];
                let bot = base_y + crate::text::descent(d.f) + d.pb + d.bw[2];
                d.paint(cx.cv, left, top, right - left, bot - top);
                k = e + 1;
            }
        }
        let mut open: Option<(i32, usize)> = None;
        let mut px = x0;
        for (k, (s, ri, _, _)) in line.iter().enumerate() {
            let f = fonts[*ri];
            px = at[k].1;
            let pw = at[k].2 - at[k].1;
            if let Some((_, ah, ab, va)) = atom[*ri] {
                // a box: where the line puts it (its exact top rounded to the pixel), for the
                // caller to lay out
                let top64 = match va {
                    VA_TOP => 0,
                    VA_BOTTOM => lh64 - ah,
                    _ => la64 - atom_tb(ah, ab, va).0,
                };
                let kb = runs[*ri].int("ai").unwrap_or(0).max(0) as usize;
                let e = r0 + h64 + top64;
                let t = crate::text::round64(e);
                ATOMS_AT.with(|a| a.borrow_mut().push((kb, px, y + t, e - t as i64 * 64)));
                if open.is_some() {
                    let (ox, orun) = open.take().unwrap_or((px, *ri));
                    cx.hit(ox, y + h, px - ox, lh, Some(run_act(&runs[orun])), runs[orun].sd("x"));
                }
                px += pw;
                continue;
            }
            if cx.draw {
                // its shadows or glows (text-shadow) under it, the first on top: at the first of
                // the run's pieces on this line, for them all (one shadow: what a browser blurs)
                let first = k == 0 || line[k - 1].1 != *ri;
                if let (true, Some(Value::Arr(ts))) = (first, runs[*ri].get("tsh")) {
                    let mut pieces: Vec<(&str, i32)> = Vec::new();
                    let mut j = k;
                    while j < line.len() && line[j].1 == *ri {
                        pieces.push((line[j].0.as_str(), at[j].1));
                        j += 1;
                    }
                    for t in ts.iter().rev() {
                        let Value::Arr(v) = t else { continue };
                        let num = |k: usize| -> i32 { if let Some(Value::Int(i)) = v.get(k) { *i as i32 } else { 0 } };
                        let col = match v.get(3) {
                            Some(Value::Str(hx)) if hx.len() == 7 => u32::from_str_radix(&hx[1..], 16).unwrap_or(cols[*ri]),
                            _ => cols[*ri],
                        };
                        crate::text::glow(cx.cv, &pieces, sy + h + (la - ascent(f)), f, lss[*ri], num(0), num(1), num(2), col, num(4).clamp(0, 255) as u32);
                    }
                }
                // a see-through colour ("fa" 0) draws nothing: only its shadows and lines of
                // their own colour show
                if !clear[*ri] {
                    cx.cv.text_ls_a(s, px, sy + h + (la - ascent(f)), f, cols[*ri], lss[*ri], alphas[*ri]);
                }
                let td = st_int(&runs[*ri], "td").unwrap_or(0) as u8;
                if td != 0 {
                    // the lines in their own colour, else the words' (as solid as they are)
                    let dc = st_color(&runs[*ri], "dc").filter(|c| readable(*c, cx.bg));
                    match dc {
                        Some(dc) => deco_lines(cx.cv, td, px, pw, sy + h + la, ascent(f), size_of(f) as i32, dc, 255),
                        None if !clear[*ri] => deco_lines(cx.cv, td, px, pw, sy + h + la, ascent(f), size_of(f) as i32, cols[*ri], alphas[*ri]),
                        None => {}
                    }
                }
            }
            let linked = runs[*ri].s("go").is_some() || runs[*ri].s("h3").is_some();
            match open {
                Some((_, orun)) if orun == *ri => {}
                Some((ox, orun)) => {
                    cx.hit(ox, y + h, px - ox, lh, Some(run_act(&runs[orun])), runs[orun].sd("x"));
                    open = if linked { Some((px, *ri)) } else { None };
                }
                None => {
                    if linked {
                        open = Some((px, *ri));
                    }
                }
            }
            px += pw;
        }
        if let Some((ox, orun)) = open {
            cx.hit(ox, y + h, px - ox, lh, Some(run_act(&runs[orun])), runs[orun].sd("x"));
        }
        h64 += lh64;
    }
    RICH_H64.with(|c| c.set(h64));
    crate::text::round64(r0 + h64)
}

/// The lines text-decoration draws under, through and over a piece of text (its width, on the
/// line's baseline): as thick as the face's own line (about a twentieth of the size), the
/// underline just under the baseline, the line through a third of the ascent up, the overline
/// at the top of the ascent; as solid as a of 255. Model: nfe_model.deco_lines.
#[allow(clippy::too_many_arguments)]
pub fn deco_lines(cv: &mut crate::gfx::Canvas, td: u8, x: i32, w: i32, base: i32, asc: i32, size: i32, c: u32, a: u32) {
    let t = ((size + 12) / 24).max(1);
    let mut bar = |y: i32| {
        if a >= 255 {
            cv.fill(x, y, w, t, c);
        } else {
            cv.fill_a(x, y, w, t, c, a);
        }
    };
    if td & 1 != 0 {
        bar(base + ((size + 8) / 16).max(1));
    }
    if td & 2 != 0 {
        bar(base - (asc + 1) / 3 - t / 2);
    }
    if td & 4 != 0 {
        bar(base - asc);
    }
}

fn st_pad(n: &Value) -> i32 {
    st_int(n, "pd").map(|v| v.max(4).min(40) as i32).unwrap_or(dp_card_pad())
}

fn st_radius(n: &Value) -> i32 {
    st_int(n, "r").map(|v| v.max(0).min(48) as i32).unwrap_or(dp_radius())
}

impl<'a> Ctx<'a> {
    fn hit(&mut self, x: i32, y: i32, w: i32, h: i32, act: Option<Action>, tag: &str) {
        if self.draw {
            if let Some(a) = act {
                self.hits.push(Hit { x, y: y - self.scroll, w, h, act: a, tag: tag.to_string() });
            }
        }
    }
}

fn field_val(cx: &Ctx, n: &Value) -> String {
    let name = n.sd("n");
    match cx.st.field(name) {
        Some(v) => v.to_string(),
        None => n.sd("v").to_string(),
    }
}

/// Lay out (and draw) node n in [x, x+w) starting at y. Returns its height.
pub fn block(cx: &mut Ctx, n: &Value, x: i32, y: i32, w: i32) -> i32 {
    let t = cx.t;
    let k = n.sd("t");
    let sy = y - cx.scroll;
    match k {
        "column" | "screen" => {
            let mut h = 0;
            for c in kids(n) {
                if h != 0 {
                    h += dp_gap();
                }
                h += block(cx, c, x, y + h, w);
            }
            h
        }
        "row" => {
            let ks = kids(n);
            if ks.is_empty() {
                return 0;
            }
            let weights: Vec<i32> = ks.iter().map(|c| num(c, "w", 1).max(1) as i32).collect();
            let total: i32 = weights.iter().sum();
            let gap = st_int(n, "gap").map(|v| v.max(0).min(48) as i32).unwrap_or(dp_gap());
            let avail = (w - gap * (ks.len() as i32 - 1)).max(0);
            let mut cx_ = x;
            let mut h = 0;
            for (i, c) in ks.iter().enumerate() {
                let cw = if i < ks.len() - 1 { avail * weights[i] / total } else { x + w - cx_ };
                let saved = cx.cv.get_clip();
                if cx.draw {
                    cx.cv.clip_x(cx_, cx_ + cw);
                }
                h = h.max(block(cx, c, cx_, y, cw));
                cx.cv.restore_clip(saved);
                cx_ += cw + gap;
            }
            h
        }
        "card" => {
            let pad = st_pad(n);
            let inner = w - 2 * pad;
            let mut h = pad;
            if !n.sd("x").is_empty() {
                h += line_h(Style::Small) + 6;
            }
            let mut first = true;
            let before = cx.hits.len();
            let saved_bg = cx.bg;
            cx.bg = st_color(n, "bg").unwrap_or(t.panel);
            for c in kids(n) {
                if !first {
                    h += 10;
                }
                first = false;
                h += block(cx, c, x + pad, y + h, inner);
            }
            cx.bg = saved_bg;
            // a card with a target opens it; its own controls, registered later, still win
            if cx.draw && n.get("go").is_some() && n.truthy("go") {
                if let Some(a) = act_of(n) {
                    let tag = if n.s("x").is_some() { n.sd("x").to_string() } else { n.sd("go").to_string() };
                    let hit = Hit { x, y: y - cx.scroll, w, h: h + pad, act: a, tag };
                    cx.hits.insert(before, hit);
                }
            }
            h + pad
        }
        "text" => {
            if let Some(Value::Arr(runs)) = n.get("r") {
                if !runs.is_empty() {
                    return rich_text(cx, n, runs, x, y, w);
                }
            }
            let s = n.sd("x");
            let st = n.sd("s");
            let f = node_font(n, style_font(st));
            let lines = wrap(s, f, w);
            if cx.draw {
                let mut col = s_color(t, st);
                if col == t.text || cx.styled {
                    col = cx.fg;
                }
                if let Some(c) = st_color(n, "fg") {
                    if readable(c, cx.bg) {
                        col = c;
                    }
                }
                let ta = n.get("st").map(|v| v.sd("ta").to_string()).unwrap_or_default();
                for (i, line) in lines.iter().enumerate() {
                    let lw = text_w(line, f);
                    let lx = match ta.as_str() {
                        "center" => x + (w - lw).max(0) / 2,
                        "right" => x + (w - lw).max(0),
                        _ => x,
                    };
                    cx.cv.text(line, lx, sy + i as i32 * line_h(f), f, col);
                }
                if n.get("go").is_some() && n.truthy("go") {
                    let a = act_of(n);
                    cx.hit(x, y, w, lines.len() as i32 * line_h(f), a, s);
                }
            }
            lines.len() as i32 * line_h(f)
        }
        "kv" => {
            let label = n.sd("x");
            let val = n.sd("r");
            let st = n.sd("s");
            let lf = Style::Ui;
            let vf = Style::Ui;
            let lw = text_w(label, lf);
            let vw = text_w(val, vf);
            let hh;
            if lw + 24 + vw <= w {
                if cx.draw {
                    cx.cv.text(label, x, sy, lf, t.dim);
                    cx.cv.text(val, x + w - vw, sy, vf, s_color(t, st));
                }
                hh = line_h(lf);
            } else {
                let vlines = wrap(val, vf, w);
                if cx.draw {
                    let l2 = ellipsize(label, lf, w);
                    cx.cv.text(&l2, x, sy, lf, t.dim);
                    for (i, line) in vlines.iter().enumerate() {
                        cx.cv.text(line, x, sy + line_h(lf) + i as i32 * line_h(vf), vf, s_color(t, st));
                    }
                }
                hh = line_h(lf) + vlines.len() as i32 * line_h(vf);
            }
            if cx.draw && n.truthy("go") {
                let a = act_of(n);
                cx.hit(x, y, w, hh, a, label);
            }
            hh
        }
        "list" => {
            let mut h = 0;
            for (i, c) in kids(n).iter().enumerate() {
                if i != 0 && cx.draw {
                    cx.cv.fill(x, sy + h, w, 1, t.dim);
                }
                if i != 0 {
                    h += 1;
                }
                h += block(cx, c, x, y + h, w);
            }
            h
        }
        "item" => {
            let title = n.sd("x");
            let sub = n.sd("sub");
            let right = n.sd("r");
            let a = act_of(n);
            let rw = text_w(right, Style::Ui) + if right.is_empty() { 0 } else { 16 };
            let chev = if a.is_some() { 24 } else { 0 };
            let tw = (w - rw - chev).max(40);
            let tf = node_font(n, Style::Ui);
            let mut tlines = wrap(title, tf, tw);
            tlines.truncate(3);
            let mut slines = if sub.is_empty() { Vec::new() } else { wrap(sub, Style::Small, tw) };
            slines.truncate(3);
            let hh = 12 + tlines.len() as i32 * line_h(tf) + slines.len() as i32 * line_h(Style::Small) + 12;
            if cx.draw {
                let mut yy = sy + 12;
                let mut tc = s_color(t, n.sd("s"));
                if cx.styled && tc == t.text {
                    tc = cx.fg;
                }
                if let Some(c) = st_color(n, "fg") {
                    if readable(c, cx.bg) {
                        tc = c;
                    }
                }
                for line in tlines.iter() {
                    cx.cv.text(line, x, yy, tf, tc);
                    yy += line_h(tf);
                }
                for line in slines.iter() {
                    cx.cv.text(line, x, yy, Style::Small, t.dim);
                    yy += line_h(Style::Small);
                }
                if !right.is_empty() {
                    cx.cv.text(right, x + w - chev - text_w(right, Style::Ui), sy + 12, Style::Ui, t.dim);
                }
                if a.is_some() {
                    cx.cv.text(">", x + w - text_w(">", Style::Ui), sy + 12, Style::Ui, t.accent);
                    cx.hit(x, y, w, hh, a, title);
                }
            }
            hh
        }
        "table" => {
            let rows = kids(n);
            if rows.is_empty() {
                return 0;
            }
            let head = rows[0].arr("c");
            let mut weights: Vec<i32> = head.iter().map(|c| if c.is_obj() { num(c, "w", 1).max(1) as i32 } else { 1 }).collect();
            if weights.is_empty() {
                weights.push(1);
            }
            let mut ncol = weights.len();
            for r in rows.iter() {
                ncol = ncol.max(r.arr("c").len());
            }
            while weights.len() < ncol {
                weights.push(1);
            }
            weights.truncate(ncol);
            let total: i32 = weights.iter().sum();
            let mut h = 0;
            for (ri, r) in rows.iter().enumerate() {
                let is_head = r.sd("s") == "head";
                let f: Style = if is_head { Style::Small } else { Style::Ui };
                let rh = line_h(f) + 12;
                if cx.draw {
                    let mut cxx = x;
                    let cells = r.arr("c");
                    for ci in 0..ncol {
                        let cw = if ci < ncol - 1 { w * weights[ci] / total } else { x + w - cxx };
                        let (s, cs) = if ci < cells.len() && cells[ci].is_obj() {
                            (cells[ci].sd("x"), cells[ci].sd("s"))
                        } else {
                            ("", "")
                        };
                        let st = if is_head { "head" } else { cs };
                        let shown = ellipsize(s, f, cw - 8);
                        cx.cv.text(&shown, cxx, sy + h + 6, f, s_color(t, st));
                        cxx += cw;
                    }
                    if ri != 0 {
                        cx.cv.fill(x, sy + h, w, 1, t.dim);
                    }
                    let a = act_of(r);
                    if a.is_some() {
                        let tag = if !r.arr("c").is_empty() { r.arr("c")[0].sd("x").to_string() } else { String::new() };
                        cx.hit(x, y + h, w, rh, a, &tag);
                    }
                }
                h += rh;
            }
            h
        }
        "button" => {
            let label = n.sd("x");
            let st = n.sd("s");
            let lf = node_font(n, Style::Ui);
            if cx.draw {
                let col;
                let r = st_radius(n);
                if let Some(bg) = st_color(n, "bg") {
                    // the page's own button
                    match (st_color(n, "bd"), st_grad(n)) {
                        (Some(bd), Some((a, b, v))) => cx.cv.frame_grad(x, sy, w, dp_btn_h(), r, bd, a, b, v),
                        (None, Some((a, b, v))) => cx.cv.round_rect_grad(x, sy, w, dp_btn_h(), r, a, b, v),
                        (Some(bd), None) => cx.cv.frame(x, sy, w, dp_btn_h(), r, bd, bg),
                        (None, None) => cx.cv.round_rect(x, sy, w, dp_btn_h(), r, bg),
                    }
                    col = st_color(n, "fg").filter(|c| readable(*c, bg)).unwrap_or(if readable(t.bg, bg) { t.bg } else { t.text });
                } else if let Some(bd) = st_color(n, "bd") {
                    cx.cv.frame(x, sy, w, dp_btn_h(), r, bd, cx.bg);
                    col = st_color(n, "fg").filter(|c| readable(*c, cx.bg)).unwrap_or(if readable(bd, cx.bg) { bd } else { cx.fg });
                } else if st == "primary" || st == "warn" {
                    let fill = if st == "primary" { t.accent } else { t.warn };
                    cx.cv.round_rect(x, sy, w, dp_btn_h(), dp_radius(), fill);
                    col = t.bg;
                } else if st == "dim" {
                    // works only through JavaScript in the browser: shown, not live
                    cx.cv.frame(x, sy, w, dp_btn_h(), dp_radius(), t.dim, t.panel);
                    col = t.dim;
                } else {
                    cx.cv.frame(x, sy, w, dp_btn_h(), dp_radius(), t.accent, t.panel);
                    col = t.accent;
                }
                let lab = ellipsize(label, lf, w - 24);
                let lx = x + ((w - text_w(&lab, lf)).max(0)) / 2;
                cx.cv.text(&lab, lx, sy + (dp_btn_h() - line_h(lf)) / 2, lf, col);
                let a = act_of(n);
                cx.hit(x, y, w, dp_btn_h(), a, label);
            }
            dp_btn_h()
        }
        "field" => {
            let label = n.sd("x");
            let name = n.sd("n");
            let val = field_val(cx, n);
            let secret = n.sd("s") == "secret";
            let focused = cx.st.focus == name && !name.is_empty();
            let lh = if label.is_empty() { 0 } else { line_h(Style::Small) + 4 };
            if cx.draw {
                if !label.is_empty() {
                    cx.cv.text(label, x, sy, Style::Small, t.dim);
                }
                cx.cv.frame(x, sy + lh, w, dp_field_h(), dp_radius(), if focused { t.accent } else { t.dim }, t.bg);
                let shown: String = if secret { "*".repeat(val.chars().count()) } else { val.clone() };
                let ty = sy + lh + (dp_field_h() - line_h(Style::Ui)) / 2;
                if !shown.is_empty() {
                    let s2 = ellipsize(&shown, Style::Ui, w - 32);
                    cx.cv.text(&s2, x + 16, ty, Style::Ui, t.text);
                } else if let Some(ph) = n.s("ph") {
                    let s2 = ellipsize(ph, Style::Ui, w - 32);
                    cx.cv.text(&s2, x + 16, ty, Style::Ui, t.dim);
                }
                cx.hit(x, y + lh, w, dp_field_h(), Some(Action::Focus { name: name.to_string(), secret, num: n.sd("km") == "num" }), name);
            }
            lh + dp_field_h()
        }
        "toggle" => {
            let label = n.sd("x");
            let name = n.sd("n");
            let on = cx.st.toggle(name).unwrap_or(n.truthy("on"));
            let hh = (line_h(Style::Ui)).max(32);
            if cx.draw {
                let l2 = ellipsize(label, Style::Ui, w - 80);
                cx.cv.text(&l2, x, sy + (hh - line_h(Style::Ui)) / 2, Style::Ui, t.text);
                let tx = x + w - 56;
                cx.cv.round_rect(tx, sy + (hh - 28) / 2, 56, 28, 14, if on { t.accent } else { t.dim });
                let kx = tx + if on { 30 } else { 2 };
                cx.cv.round_rect(kx, sy + (hh - 28) / 2 + 2, 24, 24, 12, t.bg);
                let a = Action::Toggle { name: name.to_string(), post: n.s("post").map(|s| s.to_string()), d: n.get("d").cloned(), send: n.get("send").cloned() };
                cx.hit(x, y, w, hh, Some(a), name);
            }
            hh
        }
        "file" => {
            // a file input: the chosen file's name, or an invitation; a tap opens the chooser
            let label = n.sd("x");
            let name = n.sd("n");
            let full = match cx.st.file(name) {
                Some(p) => p.rsplit('/').next().unwrap_or(p).to_string(),
                None => "Choose a file".to_string(),
            };
            let shown = ellipsize(&full, Style::Ui, (w / 2).max(40));
            let hh = line_h(Style::Ui) + 12;
            if cx.draw {
                let vw = text_w(&shown, Style::Ui);
                let l2 = ellipsize(label, Style::Ui, (w - vw - 48).max(40));
                cx.cv.text(&l2, x, sy + 6, Style::Ui, t.text);
                cx.cv.text(&shown, x + w - 24 - vw, sy + 6, Style::Ui, t.accent);
                cx.cv.text(">", x + w - text_w(">", Style::Ui), sy + 6, Style::Ui, t.accent);
                cx.hit(x, y, w, hh, Some(Action::Pick { name: name.to_string() }), name);
            }
            hh
        }
        "select" => {
            let label = n.sd("x");
            let name = n.sd("n");
            let opts: Vec<&Value> = n.arr("o").iter().filter(|o| o.is_obj()).collect();
            let cur: Option<String> = match cx.st.select(name) {
                Some(v) => Some(v.to_string()),
                None => n.s("v").map(|s| s.to_string()),
            };
            let mut shown = String::new();
            for o in opts.iter() {
                if o.s("v").map(|s| s.to_string()) == cur && cur.is_some() {
                    shown = o.sd("x").to_string();
                }
            }
            if shown.is_empty() && !opts.is_empty() {
                shown = opts[0].sd("x").to_string();
            }
            let shown = ellipsize(&shown, Style::Ui, (w / 2).max(40));
            let hh = line_h(Style::Ui) + 12;
            if cx.draw {
                let vw = text_w(&shown, Style::Ui);
                let l2 = ellipsize(label, Style::Ui, (w - vw - 48).max(40));
                cx.cv.text(&l2, x, sy + 6, Style::Ui, t.text);
                cx.cv.text(&shown, x + w - 24 - vw, sy + 6, Style::Ui, t.accent);
                cx.cv.text(">", x + w - text_w(">", Style::Ui), sy + 6, Style::Ui, t.accent);
                let a = Action::Select {
                    name: name.to_string(),
                    opts: opts.iter().map(|o| o.s("v").map(|s| s.to_string())).collect(),
                    post: n.s("post").map(|s| s.to_string()),
                    d: n.get("d").cloned(),
                };
                cx.hit(x, y, w, hh, Some(a), name);
            }
            hh
        }
        "divider" => {
            if cx.draw {
                cx.cv.fill(x, sy + 6, w, 1, t.dim);
            }
            13
        }
        "spacer" => num(n, "h", 16).max(0).min(400) as i32,
        "badge" => {
            let label = n.sd("x");
            let bw = text_w(label, Style::Small) + 20;
            let bh = line_h(Style::Small) + 8;
            if cx.draw {
                let st = if n.s("s").is_some() { n.sd("s") } else { "accent" };
                let col = s_color(t, st);
                cx.cv.frame(x, sy, bw.min(w), bh, bh / 2, col, t.panel);
                let l2 = ellipsize(label, Style::Small, w - 20);
                cx.cv.text(&l2, x + 10, sy + 4, Style::Small, col);
                if n.truthy("go") {
                    let a = act_of(n);
                    cx.hit(x, y, bw.min(w), bh, a, label);
                }
            }
            bh
        }
        "progress" => {
            let label = n.sd("x");
            let p = num(n, "p", 0).max(0).min(100) as i32;
            let lh = if label.is_empty() { 0 } else { line_h(Style::Small) + 4 };
            if cx.draw {
                if !label.is_empty() {
                    let l2 = ellipsize(label, Style::Small, w - 60);
                    cx.cv.text(&l2, x, sy, Style::Small, t.dim);
                    let pct = format!("{}%", p);
                    cx.cv.text(&pct, x + w - text_w(&pct, Style::Small), sy, Style::Small, t.dim);
                }
                cx.cv.round_rect(x, sy + lh, w, 10, 5, t.dim);
                if p != 0 {
                    let st = if n.s("s").is_some() { n.sd("s") } else { "accent" };
                    cx.cv.round_rect(x, sy + lh, (w * p / 100).max(10), 10, 5, s_color(t, st));
                }
            }
            lh + 10
        }
        "page" => page_node(cx, n, x, y, sy, w),
        "svg" => {
            // an inline icon from the page, drawn by the layout engine's SVG renderer
            let cw = n.int("w").map(|v| v as i32).unwrap_or(24);
            let ch = n.int("h").map(|v| v as i32).unwrap_or(24);
            let (dw, dh) = (crate::gfx::dp(cw).min(w).max(1), crate::gfx::dp(ch).max(1));
            if cx.draw {
                let doc = crate::html::parse(n.sd("src"));
                if let Some(e) = first_svg(&doc.root) {
                    let cur = n.s("c").and_then(hex_rgb).unwrap_or(t.text);
                    crate::svg::Svg::new(e).draw(cx.cv, x, sy, dw, dh, (((cur >> 16) & 255) as u8, ((cur >> 8) & 255) as u8, (cur & 255) as u8));
                }
            }
            dh
        }
        "img" => {
            // one of the app's own PNGs, fetched once and drawn to fit
            let src = n.sd("src");
            match crate::images::size(src) {
                Some((sw, sh)) => {
                    let (dw, dh) = crate::images::fit(sw, sh, n.int("w"), n.int("h"), w);
                    if cx.draw {
                        crate::images::draw(cx.cv, src, x, sy, dw, dh);
                    }
                    dh
                }
                None => {
                    if crate::images::failed(src) && n.s("x").is_some() {
                        let alt = n.sd("x");
                        if cx.draw {
                            let l2 = ellipsize(alt, Style::Small, w);
                            cx.cv.text(&l2, x, sy, Style::Small, t.dim);
                        }
                        line_h(Style::Small)
                    } else {
                        0
                    }
                }
            }
        }
        "game" => {
            // a canvas game: its box (status line, the canvas at its shape, the pad for key
            // games); the game host paints into it each frame
            let gw = n.int("w").unwrap_or(300).max(1) as i64;
            let gh = n.int("h").unwrap_or(150).max(1) as i64;
            let top = dp(44);
            let pad = if n.truthy("keys") { dp(190) } else { 0 };
            let avail = (crate::gfx::scr_h() - dp(260) - top - pad).max(dp(220));
            let ch = ((w as i64 * gh / gw) as i32).min(avail).max(dp(120));
            let h = top + ch + pad;
            if cx.draw {
                cx.cv.round_rect(x, sy, w, h, dp_radius(), 0x000000);
                if let Some(why) = crate::games::unavailable() {
                    let mut ly = sy + top + dp(16);
                    for line in wrap(why, Style::Small, w - dp(32)) {
                        cx.cv.text(&line, x + dp(16), ly, Style::Small, 0xBBBBBB);
                        ly += line_h(Style::Small);
                    }
                }
            }
            cx.hit(x, y, w, h, Some(Action::Game), &format!("game:{}", n.sd("id")));
            h
        }
        "image" => {
            let alt = if n.s("x").is_some() { n.sd("x") } else { "image" };
            if cx.draw {
                cx.cv.frame(x, sy, w, 120, dp_radius(), t.dim, t.panel);
                let l2 = ellipsize(alt, Style::Small, w - 32);
                cx.cv.text(&l2, x + 16, sy + 50, Style::Small, t.dim);
            }
            120
        }
        _ => {
            // unknown node type: show it was skipped, never fail the screen
            if cx.draw {
                let label = format!("[{}]", if n.s("t").is_some() { k } else { "?" });
                let l2 = ellipsize(&label, Style::Small, w);
                cx.cv.text(&l2, x, sy, Style::Small, t.dim);
            }
            line_h(Style::Small)
        }
    }
}

/// Cards are drawn before their contents: a measure pass finds the height first.
fn draw_card(cx: &mut Ctx, n: &Value, x: i32, y: i32, w: i32) -> i32 {
    let h;
    {
        let mut m = Ctx { cv: &mut *cx.cv, t: cx.t, st: cx.st, draw: false, hits: Vec::new(), scroll: cx.scroll, bg: cx.bg, fg: cx.fg, styled: cx.styled };
        h = block(&mut m, n, x, y, w);
    }
    let sy = y - cx.scroll;
    let t = cx.t;
    let bg = st_color(n, "bg").unwrap_or(t.panel);
    let r = st_radius(n);
    match (st_color(n, "bd"), st_grad(n)) {
        (Some(bd), Some((a, b, v))) => cx.cv.frame_grad(x, sy, w, h, r, bd, a, b, v),
        (None, Some((a, b, v))) => cx.cv.round_rect_grad(x, sy, w, h, r, a, b, v),
        (Some(bd), None) => cx.cv.frame(x, sy, w, h, r, bd, bg),
        (None, None) => cx.cv.round_rect(x, sy, w, h, r, bg),
    }
    let title = n.sd("x");
    if !title.is_empty() {
        let tc = if readable(t.dim, bg) { t.dim } else if readable(t.text, bg) { t.text } else { t.bg };
        let pad = st_pad(n);
        let up = ellipsize(&title.to_uppercase(), Style::Small, w - 2 * pad);
        cx.cv.text(&up, x + pad, sy + pad, Style::Small, tc);
    }
    let a = act_of(n);
    if a.is_some() {
        cx.hit(x, y, w, h, a, title);
    }
    h
}

/// Draw pass: cards first (behind), then the node itself.
pub fn paint(cx: &mut Ctx, n: &Value, x: i32, y: i32, w: i32) -> i32 {
    let k = n.sd("t");
    match k {
        "column" | "screen" => {
            let mut h = 0;
            for c in kids(n) {
                if h != 0 {
                    h += dp_gap();
                }
                h += paint(cx, c, x, y + h, w);
            }
            h
        }
        "row" => {
            let ks = kids(n);
            if ks.is_empty() {
                return 0;
            }
            let weights: Vec<i32> = ks.iter().map(|c| num(c, "w", 1).max(1) as i32).collect();
            let total: i32 = weights.iter().sum();
            let gap = st_int(n, "gap").map(|v| v.max(0).min(48) as i32).unwrap_or(dp_gap());
            let avail = (w - gap * (ks.len() as i32 - 1)).max(0);
            let mut cx_ = x;
            let mut h = 0;
            for (i, c) in ks.iter().enumerate() {
                let cw = if i < ks.len() - 1 { avail * weights[i] / total } else { x + w - cx_ };
                let saved = cx.cv.get_clip();
                if cx.draw {
                    cx.cv.clip_x(cx_, cx_ + cw);
                }
                h = h.max(paint(cx, c, cx_, y, cw));
                cx.cv.restore_clip(saved);
                cx_ += cw + gap;
            }
            h
        }
        "card" => {
            let h = draw_card(cx, n, x, y, w);
            let pad = st_pad(n);
            let inner = w - 2 * pad;
            let mut hh = pad;
            if !n.sd("x").is_empty() {
                hh += line_h(Style::Small) + 6;
            }
            let mut first = true;
            for c in kids(n) {
                if !first {
                    hh += 10;
                }
                first = false;
                hh += paint(cx, c, x + pad, y + hh, inner);
            }
            h
        }
        _ => block(cx, n, x, y, w),
    }
}

pub const KB_ROWS: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl", "zxcvbnm"];
pub const PIN_ROWS: [&str; 4] = ["123", "456", "789", "<0>"];

pub fn keyboard(cv: &mut Canvas, t: &Theme, st: &State, hits: &mut Vec<Hit>) {
    let y0 = scr_h() - dp_kb_h();
    cv.fill(0, y0, scr_w(), dp_kb_h(), t.panel);
    cv.fill(0, y0, scr_w(), 2, t.accent);
    let uh = line_h(Style::Ui);
    if st.kb_pin {
        let kw = (scr_w() - 4 * 12) / 3;
        let kh = (dp_kb_h() - 5 * 12) / 4;
        for (r, row) in PIN_ROWS.iter().enumerate() {
            for (c, ch) in row.chars().enumerate() {
                let x = 12 + c as i32 * (kw + 12);
                let y = y0 + 12 + r as i32 * (kh + 12);
                let label: String = match ch {
                    '<' => "Del".to_string(),
                    '>' => "OK".to_string(),
                    _ => ch.to_string(),
                };
                let key: String = match ch {
                    '<' => "back".to_string(),
                    '>' => "enter".to_string(),
                    _ => ch.to_string(),
                };
                cv.round_rect(x, y, kw, kh, dp_radius(), if ch == '>' { t.accent } else { t.bg });
                let col = if ch == '>' { t.bg } else { t.text };
                cv.text(&label, x + (kw - text_w(&label, Style::Ui)) / 2, y + (kh - uh) / 2, Style::Ui, col);
                hits.push(Hit { x, y, w: kw, h: kh, act: Action::Key(key.clone()), tag: format!("key:{}", key) });
            }
        }
        return;
    }
    let kh = (dp_kb_h() - 6 * 8) / 5;
    for (r, row) in KB_ROWS.iter().enumerate() {
        let n = row.chars().count() as i32;
        let kw = (scr_w() - 8 * (n + 1)) / 10;
        let x0 = (scr_w() - (n * kw + (n - 1) * 8)) / 2;
        for (c, ch) in row.chars().enumerate() {
            let label: String = if st.shift { ch.to_uppercase().collect() } else { ch.to_string() };
            let x = x0 + c as i32 * (kw + 8);
            let y = y0 + 8 + r as i32 * (kh + 8);
            cv.round_rect(x, y, kw, kh, 8, t.bg);
            cv.text(&label, x + (kw - text_w(&label, Style::Ui)) / 2, y + (kh - uh) / 2, Style::Ui, t.text);
            hits.push(Hit { x, y, w: kw, h: kh, act: Action::Key(label.clone()), tag: format!("key:{}", label) });
        }
    }
    let y = y0 + 8 + 4 * (kh + 8);
    let specials: [(&str, &str, i32); 4] = [("Shift", "shift", 140), ("Space", " ", 300), ("Del", "back", 140), ("OK", "enter", 140)];
    let total: i32 = specials.iter().map(|s| s.2).sum::<i32>() + 8 * (specials.len() as i32 - 1);
    let mut x = (scr_w() - total) / 2;
    for (label, key, kw) in specials.iter() {
        let enter = *key == "enter";
        cv.round_rect(x, y, *kw, kh, 8, if enter { t.accent } else { t.bg });
        cv.text(label, x + (kw - text_w(label, Style::Ui)) / 2, y + (kh - uh) / 2, Style::Ui, if enter { t.bg } else { t.text });
        hits.push(Hit { x, y, w: *kw, h: kh, act: Action::Key(key.to_string()), tag: format!("key:{}", key) });
        x += kw + 8;
    }
}

/// Draw a whole screen. Returns (canvas, hits, content height).
/// The frame's fixed geometry and page colours (shared by the full render and the blit).
struct Frame {
    t: &'static Theme,
    page_bg: u32,
    page_fg: u32,
    styled: bool,
    top: i32,
    view_bottom: i32,
}

fn frame(tree: &Value, st: &State) -> Frame {
    let t: &'static Theme = &THEMES[theme_index(tree.s("theme"), st.theme)];
    // the page's own background and text colour, when it gives them
    let page_bg = st_color(tree, "bg").unwrap_or(t.bg);
    let page_fg = st_color(tree, "fg").filter(|c| readable(*c, page_bg)).unwrap_or(if readable(t.text, page_bg) { t.text } else { t.bg });
    let kb = !st.focus.is_empty() && !st.hw_kb && !st.framed;
    let view_bottom = scr_h() - if kb { dp_kb_h() } else { 0 };
    let mut top = BAND + dp_bar_h();
    if tree.arr("nav").iter().any(|c| c.is_obj()) {
        top += dp_nav_h();
    }
    if st.framed {
        // a page in a frame: its box is its screen (the page around it has the bands)
        top = 0;
    }
    Frame { t, page_bg, page_fg, styled: tree.get("st").is_some(), top, view_bottom }
}

/// Lay out the page (content height) and draw its content clipped to rows [y0, y1).
fn content(cv: &mut Canvas, tree: &Value, st: &State, f: &Frame, y0: i32, y1: i32) -> (Vec<Hit>, i32) {
    let content_h;
    // a page in a frame starts at its box's top edge, as a page does in a browser's frame
    let pad = if st.framed { 0 } else { dp_pad() };
    {
        let mut m = Ctx { cv: &mut *cv, t: f.t, st, draw: false, hits: Vec::new(), scroll: st.scroll, bg: f.page_bg, fg: f.page_fg, styled: f.styled };
        content_h = pad + block(&mut m, tree, pad, f.top + pad, scr_w() - 2 * pad) + pad;
    }
    cv.set_clip(0, y0, scr_w(), y1);
    let mut cx = Ctx { cv: &mut *cv, t: f.t, st, draw: true, hits: Vec::new(), scroll: st.scroll, bg: f.page_bg, fg: f.page_fg, styled: f.styled };
    paint(&mut cx, tree, pad, f.top + pad, scr_w() - 2 * pad);
    let hits = cx.hits;
    cv.set_clip(0, 0, scr_w(), scr_h());
    (hits, content_h)
}

pub fn render(tree: &Value, st: &State) -> (Canvas, Vec<Hit>, i32) {
    let f = frame(tree, st);
    BACKDROP_SHOWN.with(|b| b.set(false));
    let mut cv = match &st.wall {
        Some(w) => Canvas::with_wall(f.page_bg, w),
        None => Canvas::new(f.page_bg),
    };
    VIEW_ROWS.with(|v| v.set((f.top, f.view_bottom)));
    let (hits, content_h) = content(&mut cv, tree, st, &f, f.top, f.view_bottom);
    if st.framed {
        return (cv, hits, content_h);
    }
    chrome(cv, tree, st, &f, hits, content_h)
}

/// The previous frame scrolled by dy (content moves up when dy > 0): its content rows are
/// moved, only the newly exposed strip is drawn, then the chrome. Pixel for pixel the same
/// as a full render (checked by `hom3nfe blitcheck` on the PC); None when it cannot apply.
/// Rows (src, dst, width, src row, dst row, rows): the CPU's copy; the device passes RGA's.
pub fn cpu_copy_rows(src: &[u32], dst: &mut [u32], w: usize, sy: usize, dy: usize, rows: usize) {
    dst[dy * w..(dy + rows) * w].copy_from_slice(&src[sy * w..(sy + rows) * w]);
}

pub fn render_scrolled(
    tree: &Value,
    st: &State,
    prev: &Canvas,
    mut cv: Canvas,
    dy: i32,
    copy: &mut dyn FnMut(&[u32], &mut [u32], usize, usize, usize, usize),
) -> Result<(Canvas, Vec<Hit>, i32), Canvas> {
    let f = frame(tree, st);
    let area = f.view_bottom - f.top;
    let n = (scr_w() * scr_h()) as usize;
    if dy == 0 || dy.abs() >= area || !st.toast.is_empty() || cv.px.len() != n || prev.px.len() != n || st.wall.is_some() || BACKDROP_SHOWN.with(|b| b.get()) {
        return Err(cv); // a wallpaper or a page's fixed backdrop stays put while the page moves: full render
    }
    let w = scr_w() as usize;
    let (top, bottom) = (f.top as usize, f.view_bottom as usize);
    let d = dy.unsigned_abs() as usize;
    let rows = bottom - top - d;
    // two buffers: the previous frame is read, the new one written (RGA's hardware path)
    let (ex0, ex1) = if dy > 0 {
        copy(&prev.px, &mut cv.px, w, top + d, top, rows);
        (f.view_bottom - dy, f.view_bottom)
    } else {
        copy(&prev.px, &mut cv.px, w, top, top + d, rows);
        (f.top, f.top - dy)
    };
    cv.fill(0, ex0, scr_w(), ex1 - ex0, f.page_bg);
    VIEW_ROWS.with(|v| v.set((f.top, f.view_bottom)));
    let (hits, content_h) = content(&mut cv, tree, st, &f, ex0, ex1);
    if st.framed {
        return Ok((cv, hits, content_h));
    }
    Ok(chrome(cv, tree, st, &f, hits, content_h))
}

/// The band, the bar, nav chips, the keyboard and the toast over the content.
fn chrome(mut cv: Canvas, tree: &Value, st: &State, f: &Frame, mut hits: Vec<Hit>, content_h: i32) -> (Canvas, Vec<Hit>, i32) {
    let t = f.t;
    let kb = !st.focus.is_empty() && !st.hw_kb;
    let view_bottom = f.view_bottom;
    let nav: Vec<&Value> = tree.arr("nav").iter().filter(|c| c.is_obj()).collect();
    cv.set_clip(0, 0, scr_w(), scr_h());
    let uh = line_h(Style::Ui);
    cv.fill(0, 0, scr_w(), BAND, t.bg);
    cv.round_rect(scr_w() / 2 - 20, 10, 40, 4, 2, t.dim);
    cv.fill(0, BAND, scr_w(), dp_bar_h(), t.panel);
    cv.fill(0, BAND + dp_bar_h() - 2, scr_w(), 2, t.accent);
    if let Some(wb) = tree.get("web") {
        web_bar(&mut cv, t, st, wb, &mut hits);
    } else {
    if st.back {
        cv.text("<", 24, BAND + (dp_bar_h() - uh) / 2, Style::Ui, t.accent);
        hits.push(Hit { x: 0, y: BAND, w: 64, h: dp_bar_h(), act: Action::Back, tag: "Back".to_string() });
    }
    let title = if tree.s("x").is_some() { tree.sd("x") } else { "HOM3" };
    let t2 = ellipsize(title, Style::Ui, scr_w() - 64 - 120);
    cv.text(&t2, 64, BAND + (dp_bar_h() - uh) / 2, Style::Ui, t.text);
    if !tree.truthy("door") {
        let mw = text_w("Pages", Style::Ui);
        cv.text("Pages", scr_w() - 24 - mw, BAND + (dp_bar_h() - uh) / 2, Style::Ui, t.accent);
        hits.push(Hit { x: scr_w() - 120, y: BAND, w: 120, h: dp_bar_h(), act: Action::Go("/ui/pages".to_string()), tag: "Pages".to_string() });
    }
    }
    if !nav.is_empty() {
        cv.fill(0, BAND + dp_bar_h(), scr_w(), dp_nav_h(), t.bg);
        let mut xx = dp_pad();
        let sh = line_h(Style::Small);
        for chip in nav.iter() {
            let label = chip.sd("x");
            let cw = text_w(label, Style::Small) + 24;
            if xx + cw > scr_w() - dp_pad() {
                break;
            }
            let sel = chip.s("go").is_some() && chip.s("go") == tree.s("at");
            cv.frame(xx, BAND + dp_bar_h() + 8, cw, dp_nav_h() - 16, (dp_nav_h() - 16) / 2, if sel { t.accent } else { t.dim }, t.bg);
            cv.text(label, xx + 12, BAND + dp_bar_h() + 8 + (dp_nav_h() - 16 - sh) / 2, Style::Small, if sel { t.accent } else { t.text });
            if let Some(g) = chip.s("go") {
                hits.push(Hit { x: xx, y: BAND + dp_bar_h(), w: cw, h: dp_nav_h(), act: Action::Go(g.to_string()), tag: label.to_string() });
            }
            xx += cw + 8;
        }
    }
    if kb {
        keyboard(&mut cv, t, st, &mut hits);
    }
    if !st.toast.is_empty() {
        let ty = view_bottom - dp_toast_h() - 12;
        cv.round_rect(dp_pad(), ty, scr_w() - 2 * dp_pad(), dp_toast_h(), dp_radius(), t.warn);
        let m2 = ellipsize(&st.toast, Style::Ui, scr_w() - 2 * dp_pad() - 32);
        cv.text(&m2, dp_pad() + 16, ty + (dp_toast_h() - uh) / 2, Style::Ui, t.bg);
    }
    (cv, hits, content_h)
}


/// The web window's bar: close, back, forward; the address (a lock when the site proved who it
/// is over TLS, "Not secure" for plain http; the site's name in full, the rest dimmed); reload,
/// or stop while a page comes in. Tapping the address opens it for typing.
fn web_bar(cv: &mut Canvas, t: &Theme, st: &State, wb: &Value, hits: &mut Vec<Hit>) {
    let y = BAND;
    let h = dp_bar_h();
    let uh = line_h(Style::Ui);
    let ty = y + (h - uh) / 2;
    let bw = dp(46);
    let loading = wb.truthy("loading");
    let glyph = |cv: &mut Canvas, g: &str, x: i32, on: bool| {
        let gw = text_w(g, Style::Title);
        let gh = line_h(Style::Title);
        cv.text(g, x + (bw - gw) / 2, y + (h - gh) / 2, Style::Title, if on { t.accent } else { t.dim });
    };
    glyph(cv, "\u{d7}", 0, true);
    hits.push(Hit { x: 0, y, w: bw, h, act: Action::Go("hom3web:close".to_string()), tag: "Close".to_string() });
    glyph(cv, "\u{2039}", bw, wb.truthy("back"));
    if wb.truthy("back") {
        hits.push(Hit { x: bw, y, w: bw, h, act: Action::Go("hom3web:back".to_string()), tag: "Back".to_string() });
    }
    glyph(cv, "\u{203a}", 2 * bw, wb.truthy("fwd"));
    if wb.truthy("fwd") {
        hits.push(Hit { x: 2 * bw, y, w: bw, h, act: Action::Go("hom3web:forward".to_string()), tag: "Forward".to_string() });
    }
    let rx = scr_w() - bw;
    glyph(cv, if loading { "\u{d7}" } else { "\u{21bb}" }, rx, true);
    let (rgo, rtag) = if loading { ("hom3web:stop", "Stop") } else { ("hom3web:reload", "Reload") };
    hits.push(Hit { x: rx, y, w: bw, h, act: Action::Go(rgo.to_string()), tag: rtag.to_string() });
    // the address
    let ax = 3 * bw + dp(4);
    let aw = (rx - dp(4) - ax).max(dp(40));
    let ah = h - dp(16);
    let ay = y + dp(8);
    cv.round_rect(ax, ay, aw, ah, ah / 2, t.bg);
    hits.push(Hit { x: ax, y, w: aw, h, act: Action::Focus { name: crate::browse::ADDRESS.to_string(), secret: false, num: false }, tag: "Address".to_string() });
    let mut x = ax + dp(14);
    let right = ax + aw - dp(14);
    if st.focus == crate::browse::ADDRESS {
        let typed = st.field(crate::browse::ADDRESS).unwrap_or("").to_string();
        let room = right - x - dp(4);
        // the end of what is typed stays in view; nothing typed yet: where the window is, dimmed
        let mut shown = typed.clone();
        while text_w(&shown, Style::Ui) > room && !shown.is_empty() {
            shown.remove(0);
        }
        let w = cv.text(&shown, x, ty, Style::Ui, t.text);
        if typed.is_empty() {
            let here = format!("{}{}", wb.sd("host"), wb.sd("rest"));
            cv.text(&ellipsize(&here, Style::Ui, room - dp(6)), x + dp(6), ty, Style::Ui, t.dim);
        }
        cv.fill(x + w + 1, ay + dp(8), 2, ah - dp(16), t.accent);
    } else {
        let lock = wb.sd("lock");
        if lock == "tls" {
            // a padlock: the shackle, then the body
            let lw = dp(12);
            let lh = dp(9);
            let ly = ty + uh / 2 - dp(2);
            cv.frame(x + dp(2), ly - dp(7), lw - dp(4), dp(10), dp(4), t.accent, t.bg);
            cv.round_rect(x, ly, lw, lh, dp(2), t.accent);
            x += lw + dp(8);
        } else if lock == "plain" {
            let sy = ay + (ah - line_h(Style::Small)) / 2;
            x += cv.text("Not secure", x, sy, Style::Small, t.warn) + dp(8);
        }
        let host = wb.sd("host").to_string();
        let rest = wb.sd("rest").to_string();
        let hostw = text_w(&host, Style::Ui);
        if hostw >= right - x {
            cv.text(&ellipsize(&host, Style::Ui, right - x), x, ty, Style::Ui, t.text);
        } else {
            x += cv.text(&host, x, ty, Style::Ui, t.text);
            if !rest.is_empty() && right - x > dp(24) {
                cv.text(&ellipsize(&rest, Style::Ui, right - x), x, ty, Style::Ui, t.dim);
            }
        }
    }
    if loading {
        // the page is coming: the bar's line in two colours
        cv.fill(0, y + h - 2, scr_w(), 2, t.dim);
        cv.fill(0, y + h - 2, scr_w() / 3, 2, t.accent);
    }
}

/// The first <svg> element in a parsed fragment.
fn first_svg(el: &crate::html::El) -> Option<&crate::html::El> {
    if el.tag == "svg" {
        return Some(el);
    }
    for k in &el.kids {
        if let crate::html::Node::El(e) = k {
            if let Some(f) = first_svg(e) {
                return Some(f);
            }
        }
    }
    None
}

/// "#rrggbb" to 0xRRGGBB.
fn hex_rgb(s: &str) -> Option<u32> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    u32::from_str_radix(h, 16).ok()
}


thread_local! {
    /// the last pages laid out
    static PAGES: std::cell::RefCell<Vec<PageEntry>> = const { std::cell::RefCell::new(Vec::new()) };
    /// the layout thread (made when a page first changes while it is shown)
    static WORKER: std::cell::RefCell<Option<Worker>> = const { std::cell::RefCell::new(None) };
    /// the path of the page the panel's frame is drawn for (set by the app before each frame)
    static CUR_PAGE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// the frames the page's canvases had drawn at the last frame
    static DRAWN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// the canvases of the page being drawn, lent by the app for the frame (`lend_games`)
    static GAMES: std::cell::RefCell<Vec<crate::games::Game>> = const { std::cell::RefCell::new(Vec::new()) };
    /// the rows of the screen the content has in the frame being drawn (under the bar, over
    /// the keyboard)
    static VIEW_ROWS: std::cell::Cell<(i32, i32)> = const { std::cell::Cell::new((0, i32::MAX)) };
    /// the frame drawn shows a page over a backdrop that stays still while it scrolls (its
    /// rows cannot just be moved: the next frame is drawn whole)
    static BACKDROP_SHOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// the pictures of the page's frames (its iframes' pages, drawn by the engine), lent by the
    /// app for the frame being drawn; each comes back with the box it was drawn in
    static SUBS: std::cell::RefCell<Vec<SubPic>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A frame of the page (an iframe the engine shows): its number in the page (data-cv "fN"),
/// its picture and the size it was drawn at, and the box on the screen the last frame drew it
/// in (where touches in it are told to its page, and the size its next picture is drawn at).
pub struct SubPic {
    pub id: String,
    pub pic: Option<(Canvas, i32, i32)>,
    pub at: Option<(i32, i32, i32, i32)>,
    /// it is in a box pinned to the screen (it stays put while the page scrolls)
    pub pinned: bool,
}

/// The pictures of the page's frames, for the frame about to be drawn.
pub fn lend_subs(subs: Vec<SubPic>) {
    SUBS.with(|s| *s.borrow_mut() = subs);
}

/// The frames' pictures back, each with the box it was drawn in (None: not on the screen).
pub fn take_subs() -> Vec<SubPic> {
    SUBS.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

/// A frame's picture in its box on the screen, inside the clip (x0, y0, x1, y1): pixel for
/// pixel when it was drawn at the box's size, else scaled to it (a box that just changed size
/// shows the last picture until the next one, drawn at its new size).
fn sub_blit(cv: &mut Canvas, pic: &(Canvas, i32, i32), rect: (i32, i32, i32, i32), clip: (i32, i32, i32, i32)) {
    let (src, pw, ph) = (&pic.0, pic.1, pic.2);
    let (bx, by, bw, bh) = rect;
    if bw <= 0 || bh <= 0 || pw <= 0 || ph <= 0 || src.px.len() < (pw * ph) as usize {
        return;
    }
    let (sw, sh) = (scr_w(), scr_h());
    let (x0, y0, x1, y1) = (clip.0.max(bx).max(0), clip.1.max(by).max(0), clip.2.min(bx + bw).min(sw), clip.3.min(by + bh).min(sh));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    for y in y0..y1 {
        let sy = (((y - by) as i64 * ph as i64) / bh as i64).min(ph as i64 - 1) as usize;
        let srow = sy * pw as usize;
        let orow = (y * sw) as usize;
        if pw == bw {
            let a = srow + (x0 - bx) as usize;
            let n = (x1 - x0) as usize;
            if let (Some(s), Some(d)) = (src.px.get(a..a + n), cv.px.get_mut(orow + x0 as usize..orow + x1 as usize)) {
                d.copy_from_slice(s);
            }
        } else {
            for x in x0..x1 {
                let sx = (((x - bx) as i64 * pw as i64) / bw as i64).min(pw as i64 - 1) as usize;
                if let (Some(p), Some(o)) = (src.px.get(srow + sx), cv.px.get_mut(orow + x as usize)) {
                    *o = *p;
                }
            }
        }
    }
}

/// A page laid out: its picture and what goes with it.
struct PageEntry {
    key: u64,
    pic: crate::gfx::Canvas,
    /// the picture's width and height
    w: i32,
    total: i32,
    /// its controls (x, y, w, h, action, label)
    hits: Vec<(i32, i32, i32, i32, String, String)>,
    /// what is pinned to the screen
    pinned: Option<crate::layout::Pinned>,
    /// its own background fixed to the screen, under it wherever it scrolls
    back: Option<crate::layout::Backdrop>,
    /// its canvases
    layers: Vec<crate::layout::CvLayer>,
    /// the page it is a picture of (its path, the width and the height of screen it was laid
    /// out for): while that page's newer picture is being made, this one is shown
    page: (String, i32, i32),
}

/// A page the layout thread is to lay out: its HTML with what goes into it (typed values,
/// choices, scroll offsets), the width and the height of screen it is for.
struct PageJob {
    key: u64,
    html: String,
    pw: i32,
    view_h: i32,
    dirs: Vec<(String, String)>,
    st: State,
    page: (String, i32, i32),
    /// a canvas of the page is drawing frames: the thread rests after this layout as long as
    /// it took (a quarter second at most), so the canvas keeps the processor and the page's own
    /// picture still follows a few times a second
    rest: bool,
}

/// What the layout thread gives back: the page laid out (none when its layout stopped on a
/// fault, which the panic hook logs), where its elements landed, its layout notes.
struct PageDone {
    key: u64,
    entry: Option<PageEntry>,
    geom: Option<crate::layout::Geom>,
    notes: Vec<String>,
}

/// The layout thread: a page whose own scripts change it while it is shown is laid out there,
/// and the panel keeps showing its last picture (canvases drawing, taps answered) until the
/// new one is ready. Only the newest layout asked for is made.
struct Worker {
    tx: std::sync::mpsc::Sender<PageJob>,
    rx: std::sync::mpsc::Receiver<PageDone>,
    /// the newest key asked for, not back yet
    waiting: Option<u64>,
}

/// A page laid out on this thread: its picture, height, controls, pinned layer, canvases,
/// where its elements landed and its layout notes.
#[allow(clippy::type_complexity)]
fn lay_out_page(html: &str, pw: i32, view_h: i32, dirs: &[(String, String)], st: &State) -> (crate::gfx::Canvas, i32, Vec<(i32, i32, i32, i32, String, String)>, Option<crate::layout::Pinned>, Vec<crate::layout::CvLayer>, Option<crate::layout::Geom>, Vec<String>, Option<crate::layout::Backdrop>) {
    let mut doc = crate::html::parse(html);
    page_inject(&mut doc.root, st);
    crate::layout::set_scroll_x(&st.scroll_x);
    let (pic, total, hits, pinned) = crate::layout::render_page(&doc, pw, dirs, view_h);
    let layers = crate::layout::take_layers();
    let geom = crate::layout::take_geom();
    let notes = crate::layout::take_notes();
    let back = crate::layout::take_backdrop();
    (pic, total, hits, pinned, layers, geom, notes, back)
}

/// The layout thread, started once; None when it cannot be (pages are then laid out here).
fn worker_start() -> Option<Worker> {
    let (tx, jobs) = std::sync::mpsc::channel::<PageJob>();
    let (done, rx) = std::sync::mpsc::channel::<PageDone>();
    let spawned = std::thread::Builder::new().name("hom3-layout".to_string()).stack_size(8 * 1024 * 1024).spawn(move || {
        while let Ok(mut job) = jobs.recv() {
            // the newest only: a page changed twice meanwhile is laid out once, as it is now
            while let Ok(j) = jobs.try_recv() {
                job = j;
            }
            let key = job.key;
            let t0 = std::time::Instant::now();
            let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lay_out_page(&job.html, job.pw, job.view_h, &job.dirs, &job.st)));
            let out = match made {
                Ok((pic, total, hits, pinned, layers, geom, notes, back)) => PageDone {
                    key,
                    entry: Some(PageEntry { key, pic, w: job.pw, total, hits, pinned, back, layers, page: job.page.clone() }),
                    geom: if job.st.geom { geom } else { None },
                    notes,
                },
                Err(_) => PageDone { key, entry: None, geom: None, notes: Vec::new() },
            };
            if done.send(out).is_err() {
                break;
            }
            if job.rest {
                std::thread::sleep(t0.elapsed().min(std::time::Duration::from_millis(250)));
            }
        }
    });
    match spawned {
        Ok(_) => Some(Worker { tx, rx, waiting: None }),
        Err(e) => {
            eprintln!("engine: the layout thread could not start ({}): pages are laid out between frames", e);
            None
        }
    }
}

/// The page the panel's frame is drawn for (its path): a page whose scripts change it keeps
/// showing its last picture while the new one is laid out.
pub fn set_page_path(path: &str) {
    CUR_PAGE.with(|c| {
        let mut c = c.borrow_mut();
        if *c != path {
            *c = path.to_string();
        }
    });
}

/// A page laid out: kept, its notes printed once a visit, its elements' places kept for its
/// scripts.
fn page_keep(key: u64, entry: PageEntry, geom: Option<crate::layout::Geom>, notes: Vec<String>) {
    if let Some(g) = geom {
        GEOMS.with(|v| {
            let mut v = v.borrow_mut();
            v.retain(|e| e.0 != key);
            v.insert(0, (key, std::rc::Rc::new(g)));
            // the panel's page and the pages in its frames each keep their last few
            v.truncate(8);
        });
    }
    // a row squeezed narrower than its content: the board's log names the box and its CSS
    for note in notes {
        // once a page visit: a page its scripts keep changing is laid out again and again
        let fresh = match NOTED.lock() {
            Ok(mut g) => {
                if g.contains(&note) {
                    false
                } else {
                    if g.len() < 64 {
                        g.push(note.clone());
                    }
                    true
                }
            }
            Err(_) => true,
        };
        if fresh {
            eprintln!("engine: page layout: {}", note);
        }
    }
    PAGES.with(|p| {
        let mut p = p.borrow_mut();
        p.retain(|e| e.key != key);
        p.insert(0, entry);
        // four pictures at most; an older picture of a page that has a newer one goes first,
        // so each page on the screen (the panel's, one in a frame of it, the monitor's copy)
        // keeps its newest while another changes
        while p.len() > 4 {
            let n = p.len();
            let old = (1..n).rev().find(|&i| p[..i].iter().any(|e| e.page == p[i].page)).unwrap_or(n - 1);
            p.remove(old);
        }
    });
}

/// What the layout thread has finished, kept. True when a new picture arrived (the frame is to
/// be drawn again).
pub fn pages_arrived() -> bool {
    let done: Vec<PageDone> = WORKER.with(|w| {
        let mut w = w.borrow_mut();
        let mut out = Vec::new();
        if let Some(wk) = w.as_mut() {
            while let Ok(d) = wk.rx.try_recv() {
                if wk.waiting == Some(d.key) {
                    wk.waiting = None;
                }
                out.push(d);
            }
        }
        out
    });
    let mut got = false;
    for d in done {
        if let Some(e) = d.entry {
            page_keep(d.key, e, d.geom, d.notes);
            got = true;
        }
    }
    got
}

/// A layout asked of the layout thread is not back yet.
pub fn pages_pending() -> bool {
    WORKER.with(|w| w.borrow().as_ref().map(|wk| wk.waiting.is_some()).unwrap_or(false))
}

/// Wait (up to `ms`) for the layout asked last, and keep it (checks wait for the page as it is).
pub fn pages_wait(ms: u64) {
    let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while pages_pending() {
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        let d = WORKER.with(|w| w.borrow().as_ref().and_then(|wk| wk.rx.recv_timeout(left.min(std::time::Duration::from_millis(50))).ok()));
        if let Some(d) = d {
            WORKER.with(|w| {
                if let Some(wk) = w.borrow_mut().as_mut() {
                    if wk.waiting == Some(d.key) {
                        wk.waiting = None;
                    }
                }
            });
            if let Some(e) = d.entry {
                page_keep(d.key, e, d.geom, d.notes);
            }
        }
    }
}

/// Ask the layout thread for this page; false when there is none (it is laid out here).
fn page_ask(job: PageJob) -> bool {
    WORKER.with(|w| {
        let mut w = w.borrow_mut();
        if w.is_none() {
            *w = worker_start();
        }
        let Some(wk) = w.as_mut() else { return false };
        if wk.waiting == Some(job.key) {
            return true; // asked already
        }
        let key = job.key;
        if wk.tx.send(job).is_err() {
            *w = None;
            return false;
        }
        wk.waiting = Some(key);
        true
    })
}

/// The app's canvases for the frame about to be drawn: a page's canvas is drawn where the page
/// has it, over what the page draws under it and under what the page draws over it.
pub fn lend_games(games: Vec<crate::games::Game>) {
    GAMES.with(|g| {
        let mut g = g.borrow_mut();
        g.clear();
        g.extend(games);
    });
}

/// The canvases back (in the order lent).
pub fn take_games() -> Vec<crate::games::Game> {
    GAMES.with(|g| std::mem::take(&mut *g.borrow_mut()))
}

/// A page node: the app's real page drawn by the layout engine (laid out once per page, width
/// and typed values; scrolling copies its rows), its controls tap targets with the converter's
/// own actions (data-h3), its fields showing what was typed (secret ones as dots).
fn page_node(cx: &mut Ctx, n: &Value, _x: i32, y: i32, sy: i32, _w: i32) -> i32 {
    use std::hash::{Hash, Hasher};
    // edge to edge: the app's page brings its own margins
    let (x, w) = (0, scr_w());
    let html = n.sd("html");
    let dirs: Vec<(String, String)> = n
        .arr("static")
        .iter()
        .filter_map(|p| match p {
            Value::Arr(v) if v.len() == 2 => match (&v[0], &v[1]) {
                (Value::Str(a), Value::Str(b)) => Some((a.clone(), b.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let pw = w.max(1);
    // the part of the screen the page has: what is pinned to the screen is placed against it
    let view_h = (scr_h() - y).max(1);
    PAGE_VIEW_H.store(view_h, std::sync::atomic::Ordering::Relaxed);
    let mut hs = std::collections::hash_map::DefaultHasher::new();
    html.hash(&mut hs);
    pw.hash(&mut hs);
    view_h.hash(&mut hs);
    // the screen's density (the panel's, a monitor's): the same page at another scale
    crate::gfx::ppi10().hash(&mut hs);
    // a web page whose images came in since: laid out again with them
    n.int("gen").unwrap_or(0).hash(&mut hs);
    // and the app's own page whose pictures the app made came in
    crate::images::pictures_in().hash(&mut hs);
    for (k, val) in cx.st.fields.iter() {
        k.hash(&mut hs);
        val.hash(&mut hs);
    }
    cx.st.toggles.hash(&mut hs);
    cx.st.selects.hash(&mut hs);
    cx.st.scroll_x.hash(&mut hs);
    cx.st.focus.hash(&mut hs);
    let key = hs.finish();
    let page_id = (CUR_PAGE.with(|c| c.borrow().clone()), pw, view_h);
    let has = |k: u64| PAGES.with(|p| p.borrow().iter().any(|e| e.key == k));
    if !has(key) {
        pages_arrived();
    }
    // the picture drawn: this page as it is now, or, while its new layout is being made on the
    // layout thread, its last picture (a page its own scripts change, shown on the panel)
    let mut draw_key = key;
    if !has(key) {
        // a page in a frame is laid out here, at once (the layout thread makes the panel's)
        let prev = if cx.st.geom && !cx.st.framed { PAGES.with(|p| p.borrow().iter().find(|e| e.page == page_id).map(|e| e.key)) } else { None };
        let asked = match prev {
            Some(pk) => {
                // the page's canvases drew since the last frame: they are moving
                let drawn: u64 = GAMES.with(|g| g.borrow().iter().filter(|g| g.page).map(|g| g.frames).sum());
                let rest = DRAWN.with(|d| d.replace(drawn) != drawn);
                let job = PageJob { key, html: html.to_string(), pw, view_h, dirs: dirs.clone(), st: cx.st.clone(), page: page_id.clone(), rest };
                if page_ask(job) {
                    draw_key = pk;
                    true
                } else {
                    false
                }
            }
            None => false,
        };
        if !asked {
            // a page from the web is laid out with a net under it: one the engine cannot lay
            // out shows as blank paper, the window and the app go on
            let made = if crate::browse::sid_of(&dirs).is_some() {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lay_out_page(html, pw, view_h, &dirs, cx.st))).ok()
            } else {
                Some(lay_out_page(html, pw, view_h, &dirs, cx.st))
            };
            let (pic, total, hits, pinned, layers, geom, notes, back) = match made {
                Some(m) => m,
                None => {
                    eprintln!("engine: web: a page the engine could not lay out (shown blank)");
                    let _paper = crate::gfx::SizeSwap::to(pw, 40);
                    (crate::gfx::Canvas::new(0x00ff_ffff), 40, Vec::new(), None, Vec::new(), None, Vec::new(), None)
                }
            };
            let entry = PageEntry { key, pic, w: pw, total, hits, pinned, back, layers, page: page_id.clone() };
            page_keep(key, entry, if cx.st.geom { geom } else { None }, notes);
        }
    }
    let key = draw_key;
    if cx.st.geom {
        SHOWN.with(|s| *s.borrow_mut() = Some((key, x, y)));
    }
    PAGES.with(|p| {
        let p = p.borrow();
        let Some(e) = p.iter().find(|e| e.key == key) else {
            return 0;
        };
        let (ew, total) = (e.w, e.total);
        if cx.draw {
            let (sw, sh) = (scr_w(), scr_h());
            let cnt = ew.min(sw - x).max(0) as usize;
            if let Some(bk) = &e.back {
                // the page over its backdrop, which stays where it is on the screen: the screen's
                // rows of the page's part of it, the backdrop under each wherever the page is
                BACKDROP_SHOWN.with(|b| b.set(true));
                for yy in y.max(0)..sh.min(y + bk.h) {
                    let b0 = ((yy - y) * ew) as usize;
                    let d0 = (yy * sw + x) as usize;
                    if b0 + cnt > bk.rgb.len() || d0 + cnt > cx.cv.px.len() {
                        continue;
                    }
                    let r = yy - sy;
                    let s0 = (r * ew) as usize;
                    if r < 0 || r >= total || s0 + cnt > e.pic.px.len() || s0 + cnt > bk.a.len() {
                        cx.cv.px[d0..d0 + cnt].copy_from_slice(&bk.rgb[b0..b0 + cnt]);
                        continue;
                    }
                    for c in 0..cnt {
                        let a = bk.a[s0 + c] as u32;
                        cx.cv.px[d0 + c] = if a >= 255 { e.pic.px[s0 + c] } else { over_pm(e.pic.px[s0 + c], bk.rgb[b0 + c], a) };
                    }
                }
            } else {
                for r in 0..total {
                    let yy = sy + r;
                    if yy < 0 || yy >= sh || cnt == 0 {
                        continue;
                    }
                    let s0 = (r * ew) as usize;
                    let d0 = (yy * sw + x) as usize;
                    if s0 + cnt <= e.pic.px.len() && d0 + cnt <= cx.cv.px.len() {
                        cx.cv.px[d0..d0 + cnt].copy_from_slice(&e.pic.px[s0..s0 + cnt]);
                    }
                }
            }
            // a web page's colour goes on above its top and below its end, as a browser's
            // canvas does
            if crate::browse::sid_of(&dirs).is_some() && total > 0 && e.back.is_none() {
                if let Some(c) = e.pic.px.get(((total - 1) * ew) as usize).copied() {
                    let y0 = (sy + total).max(0);
                    if y0 < sh {
                        cx.cv.fill(0, y0, sw, sh - y0, c);
                    }
                }
                if let Some(c) = e.pic.px.first().copied() {
                    let top = BAND + dp_bar_h();
                    if sy > top {
                        cx.cv.fill(0, top, sw, sy - top, c);
                    }
                }
            }
        }
        // the rows the content has: the page's picture is copied whole (the bar and the
        // keyboard are drawn over it after), what is laid over it keeps to these rows, in a
        // frame drawn whole and in one whose rows were moved alike
        let (sw, sh) = (scr_w(), scr_h());
        let (v0, v1) = VIEW_ROWS.with(|v| v.get());
        let (v0, v1) = (v0.max(0), v1.min(sh));
        // the page's canvases, each where the page has it: what the page's scripts drew on it
        // over what the page draws under it, and under what the page draws over it
        if cx.draw {
            GAMES.with(|games| SUBS.with(|subs| {
                let mut games = games.borrow_mut();
                let mut subs = subs.borrow_mut();
                for l in e.layers.iter() {
                    // a canvas of the page, or a frame of it (an iframe's page, drawn by the engine)
                    let mut g = games.iter_mut().find(|g| g.page && g.id == l.id);
                    let mut sub = if g.is_none() { subs.iter_mut().find(|s| s.id == l.id) } else { None };
                    if g.is_none() && sub.is_none() {
                        continue;
                    }
                    let (cx0, cy0, cx1, cy1) = ((x + l.vis.0).max(0), (sy + l.vis.1).max(v0), (x + l.vis.2).min(sw), (sy + l.vis.3).min(v1));
                    let n = (l.vis.2 - l.vis.0).max(0);
                    let lit = !l.a.is_empty() && l.under.len() == l.a.len() && l.rgb.len() == l.a.len();
                    if lit {
                        // what is under the canvas, without what the page drew over it (over the
                        // page's backdrop as much as the page lets it through)
                        for yy in cy0..cy1 {
                            let row = ((yy - sy - l.vis.1) * n) as usize;
                            for xx in cx0..cx1 {
                                let i = row + (xx - x - l.vis.0) as usize;
                                if let (Some(u), Some(o)) = (l.under.get(i), cx.cv.px.get_mut((yy * sw + xx) as usize)) {
                                    *o = match &e.back {
                                        Some(bk) => {
                                            let pa = bk.a.get(((yy - sy) * ew + xx - x) as usize).copied().unwrap_or(255) as u32;
                                            let under = bk.rgb.get(((yy - y) * ew + xx - x) as usize).copied().unwrap_or(0);
                                            if pa >= 255 { *u } else { over_pm(*u, under, pa) }
                                        }
                                        None => *u,
                                    };
                                }
                            }
                        }
                    }
                    let rect = (x + l.rect.0, sy + l.rect.1, l.rect.2, l.rect.3);
                    if let Some(g) = g.as_mut() {
                        g.compose(cx.cv, rect, (cx0, cy0, cx1, cy1));
                    } else if let Some(s) = sub.as_mut() {
                        s.at = Some(rect);
                        if let Some(pic) = s.pic.as_ref() {
                            sub_blit(cx.cv, pic, rect, (cx0, cy0, cx1, cy1));
                        }
                    }
                    if lit {
                        for yy in cy0..cy1 {
                            let row = ((yy - sy - l.vis.1) * n) as usize;
                            for xx in cx0..cx1 {
                                let i = row + (xx - x - l.vis.0) as usize;
                                let a = l.a.get(i).copied().unwrap_or(0) as u32;
                                if a == 0 {
                                    continue;
                                }
                                if let (Some(ink), Some(o)) = (l.rgb.get(i), cx.cv.px.get_mut((yy * sw + xx) as usize)) {
                                    *o = if a >= 255 { *ink } else { over_pm(*ink, *o, a) };
                                }
                            }
                        }
                    }
                }
            }));
        }
        // what is pinned to the screen stays where it is while the page scrolls under it: its
        // solid ink replaces what is there, the rest lets the page through
        // the keyboard's room for a field in what is pinned (never in a frame's own page)
        let lift = if cx.st.framed { 0 } else { cx.st.lift.max(0) };
        if let Some(pin) = &e.pinned {
            if cx.draw {
                for r in 0..pin.h {
                    let yy = y + pin.y + r - lift;
                    if yy < 0 || yy >= sh {
                        continue;
                    }
                    for c in 0..pin.w {
                        let xx = x + pin.x + c;
                        if xx < 0 || xx >= sw {
                            continue;
                        }
                        let i = (r * pin.w + c) as usize;
                        if i >= pin.a.len() || i >= pin.rgb.len() {
                            continue;
                        }
                        let a = pin.a[i] as u32;
                        if a == 0 {
                            continue;
                        }
                        let ink = pin.rgb[i];
                        let at = (yy * sw + xx) as usize;
                        if a >= 255 {
                            if at < cx.cv.px.len() {
                                cx.cv.px[at] = ink;
                            }
                        } else if yy >= v0 && yy < v1 {
                            if let Some(o) = cx.cv.px.get_mut(at) {
                                *o = over_pm(ink, *o, a);
                            }
                        }
                    }
                }
                // a canvas in a pinned box: over that box (what the page draws over it there
                // is not told apart)
                GAMES.with(|games| SUBS.with(|subs| {
                    let mut games = games.borrow_mut();
                    let mut subs = subs.borrow_mut();
                    for (hx, hy, hw, hh, h3, _label) in pin.hits.iter() {
                        let Some(id) = h3.strip_prefix("{\"t\":\"game\",\"id\":\"").and_then(|r| r.strip_suffix("\"}")) else { continue };
                        let r = (x + hx, y + hy - lift, *hw, *hh);
                        let clip = (r.0.max(0), r.1.max(v0), (r.0 + r.2).min(sw), (r.1 + r.3).min(v1));
                        if let Some(g) = games.iter_mut().find(|g| g.page && g.id == id) {
                            g.compose(cx.cv, r, clip);
                        } else if let Some(s) = subs.iter_mut().find(|s| s.id == id) {
                            // a frame in a pinned box (a corner panel showing a page of its own)
                            s.at = Some(r);
                            s.pinned = true;
                            if let Some(pic) = s.pic.as_ref() {
                                sub_blit(cx.cv, pic, r, clip);
                            }
                        }
                    }
                }));
            }
        }
        // a tap takes the last target under it: the largest are listed first, so the deepest
        // (a tab inside a header that also listens) is the one that answers; what is pinned is
        // listed after the page, so a dialog answers before what it covers
        let mut order: Vec<usize> = (0..e.hits.len()).collect();
        order.sort_by_key(|&i| (std::cmp::Reverse(e.hits[i].2 as i64 * e.hits[i].3 as i64), std::cmp::Reverse(i)));
        for &oi in order.iter() {
            let (hx, hy, hw, hh, h3, label) = &e.hits[oi];
            if let Some((act, tag)) = page_target(h3, label) {
                cx.hit(x + hx, y + hy, *hw, *hh, act, &tag);
            }
        }
        if let Some(pin) = &e.pinned {
            let scrolled = cx.scroll;
            let mut order: Vec<usize> = (0..pin.hits.len()).collect();
            order.sort_by_key(|&i| (std::cmp::Reverse(pin.hits[i].2 as i64 * pin.hits[i].3 as i64), std::cmp::Reverse(i)));
            for &oi in order.iter() {
                let (hx, hy, hw, hh, h3, label) = &pin.hits[oi];
                if let Some((act, tag)) = page_target(h3, label) {
                    // a target's place is kept as it is on the screen: this one does not scroll
                    cx.hit(x + hx, y + hy + scrolled - lift, *hw, *hh, act, &tag);
                }
            }
        }
        total
    })
}

/// Ink whose colour has its coverage already applied, over what is there (a of 255).
fn over_pm(ink: u32, under: u32, a: u32) -> u32 {
    let k = 255 - a;
    let ch = |sh: u32| (((ink >> sh) & 255) + ((under >> sh) & 255) * k / 255).min(255);
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// The layout notes already printed for the page on the screen.
static NOTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// A new page is shown: its layout notes are printed afresh.
pub fn notes_reset() {
    if let Ok(mut g) = NOTED.lock() {
        g.clear();
    }
}

/// What a tap on a box of the real page does, from what the bridge or the page's own scripts
/// marked on it (data-h3), and the name it goes by.
fn page_target(h3: &str, label: &str) -> Option<(Option<Action>, String)> {
    // a canvas the page draws on: the box the game frame shows its picture in
    if let Some(id) = h3.strip_prefix("{\"t\":\"game\",\"id\":\"").and_then(|r| r.strip_suffix("\"}")) {
        return Some((Some(Action::Game), format!("game:{}", id)));
    }
    // an element with nothing but its place in the page's scripts: no JSON to read
    if let Some(id) = h3.strip_prefix("{\"js\":\"").and_then(|r| r.strip_suffix("\"}")) {
        if !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit()) {
            return Some((Some(Action::JsClick(id.to_string())), label.to_string()));
        }
    }
    let v = crate::json::parse(h3.as_bytes()).ok()?;
    // on a page running its scripts every tap goes to the document: a file input then asks for
    // the engine's chooser, a dropdown moves its own choice, and the scripts hear of both
    let js_id = v.s("js");
    let act = if v.sd("t") == "scrollx" {
        Some(Action::ScrollX { key: v.sd("k").to_string(), max: v.int("max").unwrap_or(0) as i32 })
    } else if v.sd("t") == "scrolly" {
        Some(Action::ScrollY { key: v.sd("k").to_string(), max: v.int("max").unwrap_or(0) as i32 })
    } else if v.sd("t") == "range" {
        // a slider: its value follows the finger along it (the page's scripts hear input and
        // change, as from a browser's)
        let num = |k: &str, d: f64| -> f64 {
            match v.get(k) {
                Some(Value::Int(i)) => *i as f64,
                Some(Value::Num(f)) => *f,
                Some(Value::Str(t)) => t.trim().parse().unwrap_or(d),
                _ => d,
            }
        };
        let name = match js_id { Some(j) => format!("js:{}", j), None => v.sd("n").to_string() };
        if name.is_empty() {
            None
        } else {
            Some(Action::Range { name, min: num("min", 0.0), max: num("max", 100.0), step: num("step", 1.0) })
        }
    } else if let Some(j) = js_id {
        // the page's own scripts handle it: a watched field takes typing, the rest a tap
        if v.sd("t") == "field" {
            Some(Action::Focus { name: format!("js:{}", j), secret: v.sd("s") == "secret", num: v.sd("km") == "num" })
        } else {
            Some(Action::JsClick(j.to_string()))
        }
    } else { match v.sd("t") {
        "field" if !v.sd("n").is_empty() => Some(Action::Focus { name: v.sd("n").to_string(), secret: v.sd("s") == "secret", num: v.sd("km") == "num" }),
        "file" if !v.sd("n").is_empty() => Some(Action::Pick { name: v.sd("n").to_string() }),
        "select" if !v.sd("n").is_empty() => Some(Action::Select {
            name: v.sd("n").to_string(),
            opts: v.arr("o").iter().map(|o| o.s("v").map(|s| s.to_string())).collect(),
            post: v.s("post").map(|s| s.to_string()),
            d: v.get("d").cloned(),
        }),
        "toggle" if !v.sd("n").is_empty() => Some(Action::Toggle {
            name: v.sd("n").to_string(),
            post: v.s("post").map(|s| s.to_string()),
            d: v.get("d").cloned(),
            send: v.get("send").cloned(),
        }),
        _ => act_of(&v),
    } };
    let tag = if label.is_empty() { v.sd("n").to_string() } else { label.to_string() };
    Some((act, tag))
}

/// What was typed and chosen on the page, into its DOM before layout: fields' text (secret
/// fields as dots), toggles' checked state, dropdowns' chosen option.
fn page_inject(el: &mut crate::html::El, st: &State) {
    // a link is a link: a plain <a href> to a page of this device navigates, as in a browser
    // (what the bridge or the page's scripts marked keeps their action)
    if el.tag == "a" && !el.attrs.iter().any(|(k, _)| k == "data-h3") {
        if let Some(href) = el.attrs.iter().find(|(k, _)| k == "href").map(|(_, v)| v.clone()) {
            if href.starts_with('/') && !href.starts_with("//") && crate::http::safe_path(&href) {
                let go = crate::json::obj(vec![("t", crate::json::Value::Str("link".to_string())), ("go", crate::json::Value::Str(href))]);
                el.attrs.push(("data-h3".to_string(), go.to_json()));
            }
        }
    }
    let vals: &[(String, String)] = &st.fields;
    let h3 = el.attrs.iter().find(|(ak, _)| ak == "data-h3").map(|(_, av)| av.clone());
    if let Some(h3) = h3 {
        if h3.contains("\"t\":\"field\"") {
            if let Ok(v) = crate::json::parse(h3.as_bytes()) {
                let name = v.sd("n").to_string();
                // the field that has the keyboard is marked: the page shows it outlined, with a caret
                if !name.is_empty() && name == st.focus && !el.attrs.iter().any(|(ak, _)| ak == "data-focus") {
                    el.attrs.push(("data-focus".to_string(), "1".to_string()));
                }
                if let Some((_, val)) = vals.iter().find(|(fk, _)| *fk == name) {
                    let pw = el.attrs.iter().any(|(ak, av)| ak == "type" && av.eq_ignore_ascii_case("password"));
                    let shown = if pw || v.sd("s") == "secret" { "\u{2022}".repeat(val.chars().count()) } else { val.clone() };
                    if el.tag == "textarea" {
                        el.kids = vec![crate::html::Node::Text(shown)];
                    } else if let Some(a) = el.attrs.iter_mut().find(|(ak, _)| ak == "value") {
                        a.1 = shown;
                    } else {
                        el.attrs.push(("value".to_string(), shown));
                    }
                }
            }
        }
    }
    if let Some(h3) = el.attrs.iter().find(|(ak, _)| ak == "data-h3").map(|(_, av)| av.clone()) {
        if let Ok(v) = crate::json::parse(h3.as_bytes()) {
            let name = v.sd("n").to_string();
            if v.sd("t") == "toggle" {
                if let Some(on) = st.toggle(&name) {
                    el.attrs.retain(|(ak, _)| ak != "checked");
                    if on {
                        el.attrs.push(("checked".to_string(), String::new()));
                    }
                }
            } else if v.sd("t") == "select" {
                if let Some(chosen) = st.select(&name).map(|s| s.to_string()) {
                    page_choose(el, &chosen);
                }
            }
        }
    }
    for k in el.kids.iter_mut() {
        if let crate::html::Node::El(e) = k {
            page_inject(e, st);
        }
    }
}

/// The chosen option of a dropdown marked selected, the others not.
fn page_choose(el: &mut crate::html::El, chosen: &str) {
    for k in el.kids.iter_mut() {
        if let crate::html::Node::El(e) = k {
            if e.tag == "option" {
                let value = match e.attrs.iter().find(|(ak, _)| ak == "value") {
                    Some((_, v)) => v.clone(),
                    None => e.kids.iter().map(|n| if let crate::html::Node::Text(t) = n { t.trim().to_string() } else { String::new() }).collect::<String>(),
                };
                e.attrs.retain(|(ak, _)| ak != "selected");
                if value == chosen {
                    e.attrs.push(("selected".to_string(), String::new()));
                }
            } else {
                page_choose(e, chosen);
            }
        }
    }
}
