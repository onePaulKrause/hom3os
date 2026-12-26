//! The layout engine: a page laid out by its own CSS, the client port of
//! model/layout_model.py (every rule mirrors the reference so the two can be compared pixel
//! for pixel). Block and inline flow with the box model, flex and grid, form controls in place,
//! images and inline SVG as sized boxes, and the painting of all of it.

use crate::css::{self, over, BoxLen, Computed, Rgba, Styler, Panel, ROOT_PX};
use crate::gfx::{mix, scr_h, scr_w, text_w, Canvas};
use crate::html::{El, Node};
use crate::json::{self, Value};
use crate::text::{line_h, Style};
use crate::theme::{Theme, THEMES};
use crate::view::{self, Ctx, State};
use std::collections::HashMap;

const BLOCK: &[&str] = &[
    "html", "body", "div", "section", "article", "header", "footer", "nav", "main", "aside", "form", "p", "h1", "h2", "h3", "h4",
    "h5", "h6", "ul", "ol", "li", "dl", "dt", "dd", "table", "tr", "blockquote", "pre", "fieldset", "figure", "figcaption",
    "details", "summary", "hr", "address", "menu", "center",
];
const SKIP: &[&str] = &["head", "script", "style", "template", "noscript", "meta", "link", "title", "iframe", "object"];
const ATOMIC: &[&str] = &["input", "select", "textarea", "button", "img", "svg", "canvas", "audio"];
const UA_CONTROL_PX: f64 = 13.333;
const MAX_BOXES: usize = 4000;
const BASE_SCALE: f64 = 1.3;
const BASE_PPI: f64 = 189.0;

/// CSS px -> panel px factor (the reference's css_scale()).
pub fn sc() -> f64 {
    BASE_SCALE * (crate::gfx::ppi10() as f64 / 10.0) / BASE_PPI
}

fn round(x: f64) -> i32 {
    // Python's round(): half to even
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 && (r as i64) % 2 != 0 {
        (r - x.signum()) as i32
    } else {
        r as i32
    }
}

/// A computed box length to panel px: CSS px scaled, a percentage of the containing width.
fn px(x: BoxLen, cbw: i32) -> i32 {
    match x {
        BoxLen::Pct(p) => round(cbw as f64 * p / 100.0),
        BoxLen::Auto => 0,
        BoxLen::Px(v) => round(v * sc()),
        // a calc() sum: CSS px and a percentage of the containing block
        BoxLen::Lin(a, p) => round(a * sc() + cbw as f64 * p / 100.0),
        BoxLen::Pick(kind, args, n) => {
            let n = (n as usize).min(3).max(1);
            let vals: Vec<f64> = args[..n].iter().map(|t| t.0 * sc() + cbw as f64 * t.1 / 100.0).collect();
            let r = match kind {
                0 => vals.iter().cloned().fold(f64::INFINITY, f64::min),
                1 => vals.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
                _ => {
                    if n == 3 {
                        vals[0].max(vals[1].min(vals[2]))
                    } else {
                        vals[0]
                    }
                }
            };
            round(r)
        }
    }
}

fn ua_margin(tag: &str, em: f64) -> Option<[BoxLen; 4]> {
    let m = |t: f64, r: f64, b: f64, l: f64| Some([BoxLen::Px(t), BoxLen::Px(r), BoxLen::Px(b), BoxLen::Px(l)]);
    match tag {
        "body" => m(8.0, 8.0, 8.0, 8.0),
        "p" | "h3" | "ul" | "ol" | "dl" | "pre" | "menu" => m(em, 0.0, em, 0.0),
        "h1" => m(0.67 * em, 0.0, 0.67 * em, 0.0),
        "h2" => m(0.83 * em, 0.0, 0.83 * em, 0.0),
        "h4" => m(1.33 * em, 0.0, 1.33 * em, 0.0),
        "h5" => m(1.67 * em, 0.0, 1.67 * em, 0.0),
        "h6" => m(2.33 * em, 0.0, 2.33 * em, 0.0),
        "dd" => m(0.0, 0.0, 0.0, 40.0),
        "blockquote" | "figure" => m(em, 40.0, em, 40.0),
        "hr" => m(0.5 * em, 0.0, 0.5 * em, 0.0),
        _ => None,
    }
}

fn ua_pad_left(tag: &str) -> Option<f64> {
    match tag {
        "ul" | "ol" | "menu" => Some(40.0),
        _ => None,
    }
}

/// A box of the layout tree: an element (with its attributes), or a text run.
pub struct LBox {
    pub tag: Option<String>,
    pub attrs: Vec<(String, String)>,
    /// its computed style, kept apart from the box (a page nested 256 deep is built and laid out
    /// on a small stack: a style is large)
    pub st: Box<Computed>,
    pub kids: Vec<LBox>,
    pub text: Option<String>,
    pub inline: bool,
    pub atomic: bool,
    /// a select's options (text, selected) and a textarea's text
    pub options: Vec<(String, bool)>,
    pub inner_text: String,
    /// an svg's own element (its shapes are drawn from it)
    pub svg: Option<El>,
    /// the element's own number, never 0 and kept by its copies (a flex row lays out copies of
    /// its items): what a table's measurements are remembered by. 0 for text and for boxes made
    /// up while laying out: nothing is remembered for those. (A box's address will not do: a
    /// copy is freed after its row is laid out and the next copy can land where it was.)
    pub id: usize,
}

/// The next element's number (LBox::id).
static NEXT_BOX_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

impl LBox {
    fn attr(&self, k: &str) -> Option<&str> {
        self.attrs.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
    }
    fn tag_is(&self, t: &str) -> bool {
        self.tag.as_deref() == Some(t)
    }
    fn tag_in(&self, set: &[&str]) -> bool {
        self.tag.as_deref().map(|t| set.contains(&t)).unwrap_or(false)
    }
}

fn el_text(el: &El) -> String {
    let mut out = String::new();
    fn walk(el: &El, out: &mut String) {
        for k in &el.kids {
            match k {
                Node::Text(t) => out.push_str(t),
                Node::El(e) => walk(e, out),
            }
        }
    }
    walk(el, &mut out);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How far down a box's content starts when the box is `spare` px taller than it: half for a
/// button's label and a one-line field's text (a browser sets them in the middle), by
/// justify-content for a flex column; else 0.
fn spare_top(b: &LBox, spare: i32) -> i32 {
    let st = &b.st;
    let typ = b.attrs.iter().find(|(k, _)| k == "type").map(|(_, v)| v.to_ascii_lowercase()).unwrap_or_else(|| "text".to_string());
    if b.tag_is("button") || b.tag_is("select") || (b.tag_is("input") && !["checkbox", "radio", "range", "file", "image", "hidden"].contains(&typ.as_str())) {
        return spare / 2;
    }
    if st.display.as_deref() == Some("flex") && st.flex_direction.starts_with("column") {
        match st.justify.as_deref().unwrap_or("flex-start") {
            "center" => return spare / 2,
            "flex-end" | "end" => return spare,
            _ => {}
        }
    }
    if st.display.as_deref() == Some("table-cell") {
        // a cell in a taller row: its content where its vertical-align puts it
        match st.valign.as_deref().unwrap_or("") {
            "middle" => return spare / 2,
            "bottom" | "text-bottom" => return spare,
            _ => {}
        }
    }
    0
}

/// A select's own room round its words, whatever padding the page gives it (Chromium's, whole
/// pixels of the screen, rounded down): 4 px before them, 16 after them (its arrow's 15 and 1),
/// 1 above and below. (start, end, top) in panel px.
fn select_room() -> (i32, i32, i32) {
    let s = sc();
    ((4.0 * s) as i32, (16.0 * s) as i32, s as i32)
}

/// A text field's own width (panel px) when the page gives it none, as Chromium sizes one on a
/// screen of the panel's scale (measured: 156 fields, three faces, thirteen sizes from 10 to 24
/// px, 20 and 4 characters; 154 to the pixel, 2 a pixel off): its size attribute (20) of
/// characters of the face's average width (rounded to the pixel when that rounds it up), less
/// one of them, and the reach of its glyphs' bounds rounded; rounded up.
fn field_w(b: &LBox, em: f64) -> i32 {
    let f = fr(crate::text::kind_for(b.st.font_weight >= 600, b.st.ff, b.st.italic), round(em * sc() * 64.0));
    // a number field with a min and a max is as many characters wide as they take, and its
    // spin buttons (15px) beside them, as in a browser (min 0, max 1000: four characters)
    let num = number_chars(b);
    let n = num.unwrap_or_else(|| b.attr("size").and_then(|s| s.trim().parse::<i32>().ok()).filter(|n| *n > 0).unwrap_or(20));
    let spin = if num.is_some() { (15.0 * sc()) as i32 } else { 0 };
    spin + match crate::text::field_metrics(f) {
        Some((avg, reach, _)) if avg > 0.0 => {
            let fs = em * sc();
            let c = (avg * fs).round().max(avg * fs);
            (c * (n - 1) as f64 + (reach * fs).round()).ceil() as i32
        }
        Some((_, _, zero)) if zero > 0.0 => (zero * em * sc() * n as f64).ceil() as i32,
        _ => round(11.5 * em * sc()),
    }
}

/// How many characters wide a number field is when its min and max are set (and its step is not
/// "any"): the most its min, max and step take before the point and after it, counted as a
/// browser counts them; None for any other field.
fn number_chars(b: &LBox) -> Option<i32> {
    if !b.attr("type").is_some_and(|t| t.trim().eq_ignore_ascii_case("number")) {
        return None;
    }
    let step = b.attr("step").map(|s| s.trim().to_string()).unwrap_or_else(|| "1".to_string());
    if step.eq_ignore_ascii_case("any") {
        return None;
    }
    let lo = num_size(b.attr("min")?)?;
    let hi = num_size(b.attr("max")?)?;
    let st = num_size(&step).unwrap_or((1, 0));
    Some(lo.0.max(hi.0).max(st.0) + lo.1.max(hi.1).max(st.1))
}

/// The characters a number takes before its point (its sign too) and after it, as a browser
/// counts them for a number field's width (1000: 4 and 0; 0.25: 1 and 2; -1.5: 2 and 2).
fn num_size(v: &str) -> Option<(i32, i32)> {
    let t = v.trim();
    let x: f64 = t.parse().ok()?;
    if !x.is_finite() {
        return None;
    }
    let sign = (x < 0.0) as i32;
    let body = t.trim_start_matches(|c: char| c == '+' || c == '-');
    let plain = if body.contains('e') || body.contains('E') { format!("{}", x.abs()) } else { body.to_string() };
    let (ip, fp) = plain.split_once('.').unwrap_or((plain.as_str(), ""));
    let all = format!("{}{}", ip, fp);
    let coef = all.trim_start_matches('0');
    let digits = if coef.is_empty() { 1 } else { coef.len() as i32 };
    let exp = -(fp.len() as i32);
    if exp >= 0 {
        return Some((sign + digits, 0));
    }
    let before = exp + digits;
    Some(if before > 0 { (sign + before, 1 - exp) } else { (sign + 1, -before + digits) })
}

fn control_style(tag: &str, attrs: &[(String, String)], st: &Computed) -> Computed {
    let mut st = st.clone();
    let typ = attrs.iter().find(|(k, _)| k == "type").map(|(_, v)| v.to_ascii_lowercase()).unwrap_or_else(|| "text".to_string());
    if !st.fs_own {
        st.font_size = UA_CONTROL_PX;
    }
    if tag == "img" || tag == "svg" || tag == "canvas" || tag == "audio" {
        if !st.fs_own {
            st.font_size = ROOT_PX;
        }
        return st;
    }
    let button = tag == "button" || typ == "submit" || typ == "button" || typ == "reset";
    if tag == "input" && typ == "range" {
        // a slider: a browser's is 129 by 16 px with 2 px round it, no border and no field
        // behind it (its track and thumb are drawn in its box)
        if st.width.is_none() {
            st.width = Some(BoxLen::Px(129.0));
        }
        if st.height.is_none() {
            st.height = Some(BoxLen::Px(16.0));
        }
        if !st.padding_set {
            st.padding4 = [BoxLen::Px(0.0); 4];
        }
        if !st.margin_set {
            st.margin4 = [BoxLen::Px(2.0); 4];
        }
        if !st.border_set {
            st.border4 = [0.0; 4];
        }
        st.border_box = true;
        st.margin_set = true;
        return st;
    }
    if typ == "checkbox" || typ == "radio" {
        if !st.margin_set {
            // a browser's: 3px 3px 3px 4px round a checkbox, 3px 3px 0 5px round a radio button
            st.margin4 = if typ == "radio" {
                [BoxLen::Px(3.0), BoxLen::Px(3.0), BoxLen::Px(0.0), BoxLen::Px(5.0)]
            } else {
                [BoxLen::Px(3.0), BoxLen::Px(3.0), BoxLen::Px(3.0), BoxLen::Px(4.0)]
            };
            st.margin_set = true;
        }
        st.border_box = true;
        if st.app_none {
            // appearance: none: a box as the page styles it, with no size of its own and nothing
            // of the browser's drawn in it
            for v in [&mut st.width, &mut st.height] {
                if v.is_none() {
                    *v = Some(BoxLen::Px(0.0));
                }
            }
            return st;
        }
        // the browser's box, 13 px across; it paints the control in it itself (native_mark),
        // whatever background, border or corners the page gives the box
        if st.width.is_none() {
            st.width = Some(BoxLen::Px(13.0));
        }
        if st.height.is_none() {
            st.height = Some(BoxLen::Px(13.0));
        }
        st.padding4 = [BoxLen::Px(0.0); 4];
        st.border4 = [0.0; 4];
        st.bd = None;
        st.bd4 = Default::default();
        st.r = None;
        st.rp = 0;
        st.bg = None;
        st.bga = None;
        st.grads.clear();
        st.bg_pics.clear();
        st.bg_geo.clear();
        st.ishadows.clear();
        return st;
    }
    // a browser's button and field border is 2 px, drawn as a 1 px edge: the other pixel is
    // padding here, so the box is the browser's size (a select's and a text area's is 1 px)
    let thin = !st.border_set && tag != "select" && tag != "textarea";
    // a disabled control is greyed as a browser greys it: its own edge and face see-through
    // (the colours Chromium paints them with, measured over dark, grey and white pages), and
    // a select faded as a whole besides
    let off = attrs.iter().any(|(k, _)| k == "disabled");
    if off && tag == "select" && st.fade == 0 {
        st.fade = 77;
    }
    // (dark: the browser's dark colours, where the control's color-scheme is dark; a dark
    // button's edge is its face)
    if !st.border_set {
        st.border4 = [1.0; 4];
        st.bd = Some(match (off, st.dark) {
            (false, false) => (118, 118, 118, 1.0),
            (true, false) if button => (169, 169, 169, 0.49),
            (true, false) => (196, 196, 196, 0.75),
            (false, true) if button => (107, 107, 107, 1.0),
            (false, true) => (133, 133, 133, 1.0),
            (true, true) if button => (107, 107, 107, 0.27),
            (true, true) => (98, 98, 98, 1.0),
        });
        if st.r.is_none() {
            st.r = Some(2);
        }
    }
    if !st.padding_set {
        st.padding4 = if button {
            [BoxLen::Px(1.0), BoxLen::Px(6.0), BoxLen::Px(1.0), BoxLen::Px(6.0)]
        } else if tag == "textarea" {
            [BoxLen::Px(2.0); 4]
        } else if tag == "select" {
            // a select's room round its words is its own (select_room)
            [BoxLen::Px(0.0); 4]
        } else {
            [BoxLen::Px(1.0), BoxLen::Px(2.0), BoxLen::Px(1.0), BoxLen::Px(2.0)]
        };
    }
    if thin {
        // the rest of the 2 px border as padding: what a browser's border comes to on the
        // screen (whole pixels, rounded down) less the 1 px edge drawn
        let rest = (bw_px(2.0) - 1) as f64 / sc();
        for p in st.padding4.iter_mut() {
            if let BoxLen::Px(v) = *p {
                *p = BoxLen::Px(v + rest);
            }
        }
    }
    if st.bg.is_none() && !st.bg_none {
        let face = match (off, button, st.dark) {
            (false, true, false) => (239, 239, 239, 1.0),
            (false, false, false) => (255, 255, 255, 1.0),
            (true, true, false) => (216, 216, 216, 0.44),
            (true, false, false) => (245, 245, 245, 0.68),
            (false, true, true) => (107, 107, 107, 1.0),
            (true, true, true) => (107, 107, 107, 0.27),
            (_, false, true) => (59, 59, 59, 1.0),
        };
        st.bg = Some(face);
        // what its words stand on (a see-through colour of theirs is mixed with it)
        st.bg_eff = if face.3 < 1.0 { over(face, st.bg_eff) } else { face };
    }
    if button && st.text_align.is_none() {
        st.text_align = Some("center".to_string());
    }
    st.margin_set = true;
    st
}

/// Whether the browser paints this box as a checkbox (Some(false)) or a radio button (Some(true)):
/// an input of either type whose appearance is not none.
fn native_mark_of(b: &LBox) -> Option<bool> {
    if !b.tag_is("input") || b.st.app_none {
        return None;
    }
    match b.attr("type").map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        Some("checkbox") => Some(false),
        Some("radio") => Some(true),
        _ => None,
    }
}

/// How light a colour is to the eye (WCAG relative luminance, as Chromium works it out).
fn rel_lum(c: (i32, i32, i32)) -> f64 {
    let ch = |v: i32| {
        let v = v.clamp(0, 255) as f64 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(c.0) + 0.7152 * ch(c.1) + 0.0722 * ch(c.2)
}

/// The contrast of two colours (1 to 21).
fn contrast(a: (i32, i32, i32), b: (i32, i32, i32)) -> f64 {
    let (la, lb) = (rel_lum(a), rel_lum(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// The outline of a stroke along three points, its ends cut square and its corner pointed (a
/// path stroked with Skia's defaults: butt caps, miter joins): half its width hw either side.
fn check_pts(p: [(f64, f64); 3], hw: f64) -> Vec<(f64, f64)> {
    let side = |a: (f64, f64), b: (f64, f64)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let l = (dx * dx + dy * dy).sqrt();
        (-dy / l * hw, dx / l * hw)
    };
    let (n1, n2) = (side(p[0], p[1]), side(p[1], p[2]));
    let (d1, d2) = ((p[1].0 - p[0].0, p[1].1 - p[0].1), (p[2].0 - p[1].0, p[2].1 - p[1].1));
    // where the first leg's edge (k: which side) meets the second's
    let meet = |k: f64| {
        let (px, py) = (p[0].0 + k * n1.0, p[0].1 + k * n1.1);
        let (qx, qy) = (p[1].0 + k * n2.0, p[1].1 + k * n2.1);
        let t = ((qx - px) * d2.1 - (qy - py) * d2.0) / (d1.0 * d2.1 - d1.1 * d2.0);
        (px + d1.0 * t, py + d1.1 * t)
    };
    vec![(p[0].0 + n1.0, p[0].1 + n1.1), meet(1.0), (p[2].0 + n2.0, p[2].1 + n2.1), (p[2].0 - n2.0, p[2].1 - n2.1), meet(-1.0), (p[0].0 - n1.0, p[0].1 - n1.1)]
}

/// A checkbox or a radio button as Chromium paints it in its box (x, y, w, h: device px), its own
/// face, edge and mark whatever the page says of the box's background and border (its native
/// theme's shapes and colours, native_theme_base.cc: THIRD_PARTY_NOTICES.md; measured at the
/// panel's scale against Chromium 153, 2026-12-08). The box in whole CSS px (its pixels over
/// the scale, the fraction dropped) and the largest square of them, in its middle. A face 0.2 px
/// inside it, its corners rounded 2 px (a radio button's round); a 1 px edge round it, grey, the
/// accent round a checked radio button, none round a checked checkbox (filled with the accent
/// instead); the mark: a check from (0.2, 0.5) through (0.4, 0.7) to (0.8, 0.2) of the square,
/// 0.16 of it thick, its ends cut square and its corner pointed, in the face's colour; a dot 0.6
/// of the square across. The accent is the page's accent-color, else Chromium's blue; checked,
/// with an accent too light for a white face (contrast under 3:1), the face is Chromium's dark
/// one. Disabled: a faint grey under a see-through white face, the edge and the accent a
/// see-through grey, the page's accent unused. Dark (its color-scheme dark): Chromium's dark
/// theme, a dark grey face and a light grey edge, a light blue accent, the check in the face's
/// colour (white with an accent too dark for the dark face); disabled, a darker edge and a grey
/// accent (measured the same way). Model: layout_model.native_mark.
#[allow(clippy::too_many_arguments)]
pub fn native_mark(cv: &mut crate::gfx::Canvas, x: i32, y: i32, w: i32, h: i32, radio: bool, checked: bool, off: bool, accent: Option<Rgba>, scheme_dark: bool) {
    let z = sc();
    let (uw, uh) = (((w as f64) / z + 1e-6).floor(), ((h as f64) / z + 1e-6).floor());
    let s = uw.min(uh);
    if s <= 0.0 {
        return;
    }
    let (ox, oy) = (x as f64 + (uw - s) / 2.0 * z, y as f64 + (uh - s) / 2.0 * z);
    let bx = (x - 1, y - 1, w + 2, h + 2);
    let fill = |cv: &mut crate::gfx::Canvas, poly: Vec<(f64, f64)>, c: ((i32, i32, i32), f64)| {
        let ch = |v: i32| v.clamp(0, 255) as u8;
        crate::svg::fill_polys(cv, &[poly], (ch(c.0 .0), ch(c.0 .1), ch(c.0 .2)), c.1, bx);
    };
    let sq = |inset: f64, rad: f64| crate::svg::rrect_pts(ox + inset * z, oy + inset * z, (s - 2.0 * inset) * z, (s - 2.0 * inset) * z, rad * z);
    let edge = match (scheme_dark, off) {
        (false, _) => ((118, 118, 118), if off { 77.0 / 255.0 } else { 1.0 }),
        (true, false) => ((133, 133, 133), 1.0),
        (true, true) => ((98, 98, 98), 1.0),
    };
    if s <= 2.0 {
        // too small for more: the square in the edge's colour
        fill(cv, sq(0.0, 0.0), edge);
        return;
    }
    let acc = accent.map(|a| ((a.0, a.1, a.2), a.3.clamp(0.0, 1.0)));
    let face = if scheme_dark {
        let light = checked && !off && acc.is_some_and(|(c, _)| contrast(c, (59, 59, 59)) < 3.0);
        (if light { (255, 255, 255) } else { (59, 59, 59) }, 1.0)
    } else if off {
        ((255, 255, 255), 153.0 / 255.0)
    } else if checked && acc.is_some_and(|(c, _)| contrast(c, (255, 255, 255)) < 3.0) {
        ((59, 59, 59), 1.0)
    } else {
        ((255, 255, 255), 1.0)
    };
    let ink = match (scheme_dark, off) {
        (false, true) => ((118, 118, 118), 77.0 / 255.0),
        (false, false) => acc.unwrap_or(((0, 117, 255), 1.0)),
        (true, true) => ((117, 117, 117), 1.0),
        (true, false) => acc.unwrap_or(((153, 200, 255), 1.0)),
    };
    let r = if radio { s / 2.0 } else { 2.0 };
    if off && !scheme_dark {
        fill(cv, sq(0.2, r), ((169, 169, 169), 51.0 / 255.0));
    }
    fill(cv, sq(0.2, r), face);
    if radio || !checked {
        let rb = r.min((s - 1.0) / 2.0);
        fill(cv, crate::svg::ring_pts(&sq(0.0, rb + 0.5), &sq(1.0, (rb - 0.5).max(0.0))), if checked { ink } else { edge });
    }
    if checked && radio {
        fill(cv, sq(0.2 * s, r), ink);
    } else if checked {
        fill(cv, sq(0.0, r), ink);
        let k = s * z;
        fill(cv, check_pts([(ox + 0.2 * k, oy + 0.5 * k), (ox + 0.4 * k, oy + 0.7 * k), (ox + 0.8 * k, oy + 0.2 * k)], 0.08 * k), face);
    }
}

/// A slider's (input type range) min, max, step (0: none) and value, as a browser makes them:
/// 0 to 100 in steps of 1 unless its attributes say otherwise; its value between them on a step,
/// the middle when it has none.
pub fn range_values(b: &LBox) -> (f64, f64, f64, f64) {
    let num = |k: &str| b.attr(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
    let lo = num("min").unwrap_or(0.0);
    let hi = num("max").unwrap_or(100.0).max(lo);
    let step = match b.attr("step").map(|s| s.trim().to_ascii_lowercase()) {
        Some(s) if s == "any" => 0.0,
        Some(s) => s.parse::<f64>().ok().filter(|v| *v > 0.0 && v.is_finite()).unwrap_or(1.0),
        None => 1.0,
    };
    let raw = num("value").unwrap_or(lo + (hi - lo) / 2.0);
    (lo, hi, step, range_snap(lo, hi, step, raw))
}

/// A value made one a slider can hold: between min and max, on a step from min.
pub fn range_snap(lo: f64, hi: f64, step: f64, v: f64) -> f64 {
    let mut n = v.clamp(lo, hi.max(lo));
    if step > 0.0 {
        n = lo + ((n - lo) / step).round() * step;
        if n > hi + 1e-9 {
            n -= step;
        }
    }
    n
}

/// A slider's thumb's radius for a box h px tall: half the box, 8 CSS px at most.
pub fn range_thumb_r(h: i32) -> i32 {
    (h / 2).max(2).min(round(8.0 * sc()).max(2))
}

/// What a control shows: (text, is_placeholder).
fn control_text(b: &LBox) -> (String, bool) {
    let tag = b.tag.as_deref().unwrap_or("");
    let typ = b.attr("type").map(|t| t.to_ascii_lowercase()).unwrap_or_else(|| "text".to_string());
    if tag == "select" {
        let pick = b.options.iter().find(|(_, sel)| *sel).or_else(|| b.options.first());
        return (format!("{}  \u{25be}", pick.map(|(t, _)| t.clone()).unwrap_or_default()), false);
    }
    if tag == "textarea" {
        if !b.inner_text.trim().is_empty() {
            return (b.inner_text.clone(), false);
        }
        return (b.attr("placeholder").unwrap_or("").to_string(), true);
    }
    if typ == "submit" || typ == "button" || typ == "reset" {
        let dflt = match typ.as_str() {
            "submit" => "Submit",
            "reset" => "Reset",
            _ => "",
        };
        return (b.attr("value").filter(|v| !v.is_empty()).unwrap_or(dflt).to_string(), false);
    }
    if typ == "password" {
        if let Some(v) = b.attr("value").filter(|v| !v.is_empty()) {
            return ("\u{2022}".repeat(v.chars().count()), false);
        }
    }
    if let Some(v) = b.attr("value").filter(|v| !v.is_empty()) {
        return (v.to_string(), false);
    }
    (b.attr("placeholder").unwrap_or("").to_string(), true)
}

/// A styled run of inline text, as the reference's run dict (x, st{fs, fw, fg, ff, it, ls, td,
/// dc}, br): size, bold, colour, family (1 mono, 2 serif), italic, letter-spacing (64ths of a
/// panel px), the lines drawn with it (1 underline, 2 line-through, 4 overline) and their colour.
#[derive(Clone, Default)]
struct Run {
    x: String,
    /// its size in 64ths of a px (the CSS size at the screen's scale, not rounded to a pixel)
    fz: i32,
    fw: Option<i32>,
    fg: Option<Rgba>,
    br: bool,
    ff: u8,
    it: bool,
    ls: i32,
    td: u8,
    dc: Option<Rgba>,
    /// line height in 64ths of a panel px (0: the font's own), as a browser keeps it (not rounded
    /// to a pixel: its lines add up exactly)
    lh: i32,
    /// what a tap on these words reaches: the nearest link or element the page's scripts know
    /// around them inside the line (its data-h3, or its place in the scripts)
    tgt: Option<String>,
    /// a box among the words (x is view::OBJ): its number among the line's boxes, its width
    /// (px), height and baseline (64ths of a px under its top, raised by a length its
    /// vertical-align gives) and its vertical-align (view::VA_*)
    atom: Option<[i32; 5]>,
    /// an inline element with nothing in it (x is empty): no width of its own, but its face and
    /// line height stand in its line as its text would, as a browser's empty inline box does
    strut: bool,
    /// such an element with a box of its own across (margin, border or padding left or right):
    /// its line is no empty line, as a browser counts it (its box shows even alone)
    boxed: bool,
    /// the inline element round these words that has a box of its own to show (a code chip, a
    /// tag): its padding, border, background and margins
    deco: Option<std::rc::Rc<Deco>>,
    /// the white space its text keeps (css Computed.ws): 2 pre, 3 pre-wrap, 4 pre-line
    ws: u8,
    /// its text's shadows (text-shadow), the first on top: x, y, blur (64ths of a panel px: a
    /// browser blurs by a Gaussian of half the blur, not rounded to a pixel), colour (None: the
    /// text's own)
    tsh: Vec<(i32, i32, i32, Option<Rgba>)>,
    /// its colour is wholly see-through (transparent): its words are not drawn, their shadows are
    clear: bool,
    /// how solid its colour is (of 255) where it is partly see-through: its words are drawn so
    /// over what is under them (None: solid)
    fa: Option<u8>,
}

/// An inline element's own box among its words, as a browser draws it: its margin, border and
/// padding on the left before its first word and on the right after its last (on the line each
/// falls on), its background and border round its words on each line from the top of its face
/// (less its padding and border above) to the bottom (with those below); the line's height
/// is not changed by them.
#[derive(Clone, Default)]
struct Deco {
    /// which element (the runs of one element share it)
    id: i64,
    /// margin, border and padding before its first word and after its last, px
    pre: i32,
    post: i32,
    /// its own margins, left and right (its background starts inside them)
    ml: i32,
    mr: i32,
    bg: Option<Rgba>,
    bd: Option<Rgba>,
    /// border widths: top, right, bottom, left
    bw: [i32; 4],
    r: i32,
    pt: i32,
    pb: i32,
    /// its face: its background covers what the face reaches above and below the baseline (its
    /// size in 64ths of a px)
    fz: i32,
    fw: bool,
    ff: u8,
    it: bool,
}

impl Deco {
    /// The element's box when it has one to show (a background, a border, padding or margins
    /// across): None for a plain span.
    fn of(b: &LBox) -> Option<Deco> {
        if b.tag.is_none() || !b.inline || b.atomic {
            return None;
        }
        let st = &b.st;
        // lengths in px only (a percentage of the line has nothing to be of here)
        let len = |v: BoxLen| -> i32 {
            match v {
                BoxLen::Px(_) => px(v, 0),
                _ => 0,
            }
        };
        let bw = [bw_px(st.border4[0]), bw_px(st.border4[1]), bw_px(st.border4[2]), bw_px(st.border4[3])];
        let (ml, mr) = (len(st.margin4[3]), len(st.margin4[1]));
        let (pl, pr) = (len(st.padding4[3]), len(st.padding4[1]));
        let (pt, pb) = (len(st.padding4[0]), len(st.padding4[2]));
        let bg = st.bg.filter(|c| c.3 > 0.0);
        let bd = st.bd.filter(|c| c.3 > 0.0 && bw.iter().any(|w| *w > 0));
        if bg.is_none() && bd.is_none() && ml == 0 && mr == 0 && pl == 0 && pr == 0 {
            return None;
        }
        let bd = bd.map(|c| if c.3 < 1.0 { over(c, st.bg_eff) } else { c });
        Some(Deco {
            id: b as *const LBox as i64,
            pre: ml + bw[3] + pl,
            post: pr + bw[1] + mr,
            ml,
            mr,
            bg,
            bd,
            bw: if bd.is_some() { bw } else { [0; 4] },
            r: st.r.map(|r| round(r as f64 * sc())).unwrap_or(0),
            pt,
            pb,
            fz: fz_of(st),
            fw: st.font_weight >= 600,
            ff: st.ff,
            it: st.italic,
        })
    }

    fn value(&self) -> Value {
        let hex = |c: Rgba| Value::Str(format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2));
        let mut o: Vec<(&str, Value)> = vec![
            ("id", Value::Int(self.id)),
            ("pre", Value::Int(self.pre as i64)),
            ("post", Value::Int(self.post as i64)),
            ("ml", Value::Int(self.ml as i64)),
            ("mr", Value::Int(self.mr as i64)),
            ("bw", Value::Arr(self.bw.iter().map(|w| Value::Int(*w as i64)).collect())),
            ("r", Value::Int(self.r as i64)),
            ("pt", Value::Int(self.pt as i64)),
            ("pb", Value::Int(self.pb as i64)),
            ("fz", Value::Int(self.fz as i64)),
        ];
        if let Some(c) = self.bg {
            o.push(("bg", hex(c)));
        }
        if let Some(c) = self.bd {
            o.push(("bd", hex(c)));
        }
        if self.fw {
            o.push(("fw", Value::Int(700)));
        }
        if self.ff != 0 {
            o.push(("ff", Value::Int(self.ff as i64)));
        }
        if self.it {
            o.push(("it", Value::Int(1)));
        }
        json::obj(o)
    }
}

impl Run {
    fn value(&self) -> Value {
        let mut st: Vec<(&str, Value)> = vec![("fz", Value::Int(self.fz as i64))];
        if self.strut {
            st.push(("sr", Value::Int(if self.boxed { 2 } else { 1 })));
        }
        if let Some(w) = self.fw {
            st.push(("fw", Value::Int(w as i64)));
        }
        if let Some(c) = self.fg {
            st.push(("fg", Value::Str(format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2))));
        }
        if self.clear {
            st.push(("fa", Value::Int(0)));
        } else if let Some(a) = self.fa {
            st.push(("fa", Value::Int(a as i64)));
        }
        if self.ff != 0 {
            st.push(("ff", Value::Int(self.ff as i64)));
        }
        if self.it {
            st.push(("it", Value::Int(1)));
        }
        if self.ls != 0 {
            st.push(("ls", Value::Int(self.ls as i64)));
        }
        if self.lh != 0 {
            st.push(("lq", Value::Int(self.lh as i64)));
        }
        if self.td != 0 {
            st.push(("td", Value::Int(self.td as i64)));
            if let Some(c) = self.dc {
                st.push(("dc", Value::Str(format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2))));
            }
        }
        let mut o = vec![("x", Value::Str(self.x.clone())), ("st", json::obj(st))];
        if let Some(t) = &self.tgt {
            o.push(("h3", Value::Str(t.clone())));
        }
        if let Some(d) = &self.deco {
            o.push(("dx", d.value()));
        }
        if self.ws != 0 {
            o.push(("ws", Value::Int(self.ws as i64)));
        }
        if !self.tsh.is_empty() {
            let one = |t: &(i32, i32, i32, Option<Rgba>)| {
                let (hex, a) = match t.3 {
                    Some(c) => (format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2), round(c.3 * 255.0).clamp(0, 255) as i64),
                    // the text's own colour, as solid as it is
                    None => (String::new(), if self.clear { 0 } else { self.fa.map(|a| a as i64).unwrap_or(255) }),
                };
                Value::Arr(vec![Value::Int(t.0 as i64), Value::Int(t.1 as i64), Value::Int(t.2 as i64), Value::Str(hex), Value::Int(a)])
            };
            o.push(("tsh", Value::Arr(self.tsh.iter().map(one).collect())));
        }
        if let Some([ai, aw, ah, ab, va]) = self.atom {
            o.push(("ai", Value::Int(ai as i64)));
            o.push(("aw", Value::Int(aw as i64)));
            o.push(("ah", Value::Int(ah as i64)));
            o.push(("ab", Value::Int(ab as i64)));
            o.push(("va", Value::Int(va as i64)));
        }
        json::obj(o)
    }

    /// Its width in 64ths of a px (a box among the words: the box's).
    fn w64(&self, s: &str) -> i64 {
        match self.atom {
            Some(a) => a[1] as i64 * 64,
            None => crate::text::width64(s, self.style(), self.ls),
        }
    }

    /// The face the run is drawn with.
    fn style(&self) -> Style {
        fr(crate::text::kind_for(self.fw.unwrap_or(400) >= 600, self.ff, self.it), self.fz)
    }
}

/// A box's text shadows (text-shadow) in panel px.
fn tsh_of(st: &Computed) -> Vec<(i32, i32, i32, Option<Rgba>)> {
    st.tsh.iter().map(|t| (round(t.0 * sc() * 64.0), round(t.1 * sc() * 64.0), round(t.2 * sc() * 64.0).max(0), t.3)).collect()
}

/// A box's font size in 64ths of a px: its CSS size at the screen's scale, as a browser sets
/// text (not rounded to a pixel).
fn fz_of(st: &Computed) -> i32 {
    round(st.font_size * sc() * 64.0).max(64)
}

/// A page's face at a size in 64ths of a px (text::Style::Fr).
fn fr(kind: u8, fz: i32) -> Style {
    Style::Fr(kind, fz.clamp(9 * 64, crate::text::MAX_TEXT_PX as i32 * 64) as u16)
}

/// A box's corner radius in panel px, for a box w by h: its length (scaled as every length
/// is), or its percentage of the box's shorter side (half: a circle of a square).
fn corner_r(st: &Computed, w: i32, h: i32) -> i32 {
    if st.rp > 0 {
        return (w.min(h).max(0) * st.rp as i32 + 50) / 100;
    }
    st.r.map(|r| round(r as f64 * sc())).unwrap_or(0)
}

/// Line height in 64ths of a panel px (0: the font's own), as Chromium keeps it: a length (px,
/// em, a percentage) to the nearest 64th; a number times the font size in 64ths, rounded down
/// (measured there, 2026-12-08). Model: lh64.
fn lh64(st: &Computed) -> i32 {
    match (st.line_height, st.lh_f) {
        (Some(_), Some(k)) => ((fz_of(st) as f64 * k).floor() as i32).max(0),
        (Some(l), None) => round(l * sc() * 64.0).max(0),
        _ => 0,
    }
}

/// The list markers written as words (numbers, letters): the rest are symbols.
const LIST_WORDS: &[&str] = &["decimal", "decimal-leading-zero", "lower-alpha", "lower-latin", "upper-alpha", "upper-latin", "lower-roman", "upper-roman"];

/// A list item's marker as a browser writes it (the symbol or number and a space after it), or
/// none.
fn list_marker(kind: &str, n: i64) -> Option<String> {
    fn alpha(mut n: i64, upper: bool) -> String {
        if n <= 0 {
            return n.to_string();
        }
        let mut out: Vec<char> = Vec::new();
        while n > 0 {
            n -= 1;
            let c = (b'a' + (n % 26) as u8) as char;
            out.push(if upper { c.to_ascii_uppercase() } else { c });
            n /= 26;
        }
        out.iter().rev().collect()
    }
    fn roman(n: i64, upper: bool) -> String {
        if n <= 0 || n >= 4000 {
            return n.to_string();
        }
        let table = [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")];
        let mut n = n;
        let mut out = String::new();
        for (v, s) in table.iter() {
            while n >= *v {
                out.push_str(s);
                n -= v;
            }
        }
        if upper {
            out.to_ascii_uppercase()
        } else {
            out
        }
    }
    match kind {
        "none" => None,
        "circle" => Some("\u{25e6} ".to_string()),
        "square" => Some("\u{25aa} ".to_string()),
        "decimal" => Some(format!("{}. ", n)),
        "decimal-leading-zero" => Some(if (0..10).contains(&n) { format!("0{}. ", n) } else { format!("{}. ", n) }),
        "lower-alpha" | "lower-latin" => Some(format!("{}. ", alpha(n, false))),
        "upper-alpha" | "upper-latin" => Some(format!("{}. ", alpha(n, true))),
        "lower-roman" => Some(format!("{}. ", roman(n, false))),
        "upper-roman" => Some(format!("{}. ", roman(n, true))),
        _ => Some("\u{2022} ".to_string()),
    }
}

/// Letter-spacing in 64ths of a panel px.
fn ls64(st: &Computed) -> i32 {
    st.ls.map(|l| round(l * sc() * 64.0)).unwrap_or(0)
}

/// A part of a run of inline content: atomic boxes side by side (buttons, fields, images,
/// inline blocks), or the text between them.
/// A piece of a run of inline content: a box with the link or element its words reach and how
/// much of them shows (what the inline elements opened up around it gave).
type Piece<'a> = (&'a LBox, Option<String>, f64, Option<std::rc::Rc<Deco>>);

/// A run of inline content as its pieces in order: an inline element holding an atomic box (a
/// button, a field, a picture, an inline block) opens up, so each atomic box takes its own
/// place among the words; its words keep the link it is and how faded it is.
fn inline_pieces<'a>(pending: &[&'a LBox]) -> Vec<Piece<'a>> {
    fn has_atom(bx: &LBox) -> bool {
        bx.kids.iter().any(|k| (k.atomic || (k.text.is_none() && has_atom(k))) && !out_of_flow(k))
    }
    fn flat<'a>(bx: &'a LBox, tgt: Option<String>, see: f64, deco: Option<std::rc::Rc<Deco>>, out: &mut Vec<Piece<'a>>) {
        if !bx.atomic && bx.text.is_none() && has_atom(bx) {
            let see = if bx.tag.is_some() && bx.inline && bx.st.fade > 0 { see * (255 - bx.st.fade as i32) as f64 / 255.0 } else { see };
            let own = if bx.inline && !bx.st.inert { inline_target(bx) } else { None };
            let tgt = own.or(if bx.st.inert { None } else { tgt });
            let deco = Deco::of(bx).map(std::rc::Rc::new).or(deco);
            for k in &bx.kids {
                flat(k, tgt.clone(), see, deco.clone(), out);
            }
        } else {
            out.push((bx, tgt, see, deco));
        }
    }
    let mut out: Vec<Piece<'a>> = Vec::new();
    for ib in pending {
        flat(ib, None, 1.0, None, &mut out);
    }
    out
}

/// Taken out of the flow (position: absolute or fixed): it takes no space where it is written.
fn out_of_flow(b: &LBox) -> bool {
    b.text.is_none() && matches!(b.st.position.as_deref(), Some("absolute") | Some("fixed"))
}

/// A containing block for the absolutely positioned boxes under it.
fn positioned(b: &LBox) -> bool {
    matches!(b.st.position.as_deref(), Some("relative") | Some("absolute") | Some("fixed") | Some("sticky"))
}

/// An out-of-flow box's own number, kept as an attribute so its copies (flex items are copied
/// when laid out) are still the same box: where it would have sat in the flow is kept by it.
const UID: &str = "\u{1}uid";

fn uid(b: &LBox) -> usize {
    b.attr(UID).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0)
}

fn number_out_of_flow(b: &mut LBox, n: &mut usize) {
    if out_of_flow(b) {
        *n += 1;
        b.attrs.push((UID.to_string(), n.to_string()));
    }
    for k in b.kids.iter_mut() {
        number_out_of_flow(k, n);
    }
}

/// The absolutely positioned boxes b is the containing block of: those under it with no other
/// positioned box in between; lowest z-index first, then as written.
fn own_abs(b: &LBox) -> Vec<&LBox> {
    fn gather_abs<'a>(n: &'a LBox, out: &mut Vec<&'a LBox>) {
        for k in n.kids.iter() {
            if k.text.is_some() {
                continue;
            }
            match k.st.position.as_deref() {
                Some("absolute") => out.push(k),
                Some("relative") | Some("fixed") | Some("sticky") => {}
                _ => gather_abs(k, out),
            }
        }
    }
    let mut out: Vec<&LBox> = Vec::new();
    gather_abs(b, &mut out);
    out.sort_by_key(|a| a.st.z.unwrap_or(0));
    out
}

/// Of the absolutely positioned boxes b is the containing block of, those a browser paints
/// under a positioned box of b's own flow (position: relative or sticky, same containing block):
/// one with a lower z-index than that box, or the same z-index and written before it.
/// Positioned boxes are painted by z-index, then in the order written; the box in the flow is
/// painted with b's content here, so such a layer is painted before the content (a scene's
/// backdrop layers, then the box with the page in it).
fn abs_under_flow(b: &LBox) -> Vec<&LBox> {
    fn walk_pos<'a>(n: &'a LBox, absl: &mut Vec<(usize, &'a LBox)>, rel: &mut Vec<(usize, i32)>, at: &mut usize) {
        for k in n.kids.iter() {
            if k.text.is_some() {
                continue;
            }
            match k.st.position.as_deref() {
                Some("absolute") => {
                    absl.push((*at, k));
                    *at += 1;
                }
                Some("relative") | Some("sticky") => {
                    rel.push((*at, k.st.z.unwrap_or(0)));
                    *at += 1;
                }
                Some("fixed") => {}
                _ => walk_pos(k, absl, rel, at),
            }
        }
    }
    let mut absl: Vec<(usize, &LBox)> = Vec::new();
    let mut rel: Vec<(usize, i32)> = Vec::new();
    let mut at = 0usize;
    walk_pos(b, &mut absl, &mut rel, &mut at);
    let mut under: Vec<&LBox> = Vec::new();
    for (i, a) in absl.iter() {
        let za = a.st.z.unwrap_or(0);
        if rel.iter().any(|(j, zr)| za < *zr || (za == *zr && *i < *j)) {
            under.push(*a);
        }
    }
    under
}

/// Every box pinned to the screen (position: fixed) under b; lowest z-index first.
fn all_fixed(b: &LBox) -> Vec<&LBox> {
    fn gather_fixed<'a>(n: &'a LBox, out: &mut Vec<&'a LBox>) {
        for k in n.kids.iter() {
            if k.text.is_some() {
                continue;
            }
            if k.st.position.as_deref() == Some("fixed") {
                out.push(k);
            } else {
                gather_fixed(k, out);
            }
        }
    }
    let mut out: Vec<&LBox> = Vec::new();
    gather_fixed(b, &mut out);
    out.sort_by_key(|a| a.st.z.unwrap_or(0));
    out
}

fn runs_of(b: &LBox, out: &mut Vec<Run>) {
    runs_in(b, out, None, 1.0, None);
}

/// The target of an element inside a line of text (a link, an element the page's scripts know),
/// as a block's is (`block`, `row_box`): its words take taps for it.
fn inline_target(b: &LBox) -> Option<String> {
    if let Some(h3) = b.attr("data-h3") {
        return if !h3.is_empty() && !h3.contains("\"t\":\"form\"") { Some(h3.to_string()) } else { None };
    }
    let j = b.attr("data-j")?;
    if !j.is_empty() && j.bytes().all(|c| c.is_ascii_digit()) {
        Some(format!("{{\"js\":\"{}\"}}", j))
    } else {
        None
    }
}

/// see: how much of the words shows (1 all of it): what the faded inline boxes around them
/// (opacity below 1) leave.
/// deco: the nearest inline element round them with a box of its own to show.
fn runs_in(b: &LBox, out: &mut Vec<Run>, tgt: Option<&str>, see: f64, deco: Option<&std::rc::Rc<Deco>>) {
    if out_of_flow(b) {
        return;
    }
    let own_deco = Deco::of(b).map(std::rc::Rc::new);
    let deco = own_deco.as_ref().or(deco);
    let see = if b.tag.is_some() && b.inline && !b.atomic && b.st.fade > 0 { see * (255 - b.st.fade as i32) as f64 / 255.0 } else { see };
    let own = if b.inline && !b.atomic && !b.st.inert { inline_target(b) } else { None };
    let tgt = own.as_deref().or(if b.st.inert { None } else { tgt });
    if let Some(t) = &b.text {
        let st = &b.st;
        let mut x = t.clone();
        match st.text_transform.as_deref() {
            Some("uppercase") => x = x.to_uppercase(),
            Some("lowercase") => x = x.to_lowercase(),
            _ => {}
        }
        // a see-through colour (rgba, or under a faded inline box): its words drawn see-through
        // over whatever is under them, as a browser blends them (it was mixed with one colour
        // taken to be under them, wrong over a picture or a gradient)
        let fg = st.color.map(|c| (c.0, c.1, c.2, 1.0));
        let a = st.color.map(|c| round(c.3 * see * 255.0).clamp(0, 255)).unwrap_or(255);
        let clear = st.color.is_some() && a == 0;
        let fa = if a < 255 && !clear { Some(a as u8) } else { None };
        out.push(Run { x, fz: fz_of(st), fw: if st.font_weight >= 600 { Some(700) } else { None }, fg, br: false, ff: st.ff, it: st.italic, ls: ls64(st), td: st.deco, dc: st.deco_c, lh: lh64(st), tgt: tgt.map(|t| t.to_string()), atom: None, strut: false, boxed: false, deco: deco.cloned(), ws: st.ws, tsh: tsh_of(st), clear, fa });
        return;
    }
    if b.tag_is("br") {
        out.push(Run { x: "\n".to_string(), br: true, ..Default::default() });
        return;
    }
    let had = out.len();
    for k in &b.kids {
        runs_in(k, out, tgt, see, deco);
    }
    if out.len() == had && b.tag.is_some() && b.inline && !b.atomic {
        // an inline element with nothing in it: its face and line height still stand in its
        // line (and its box, when it has one to show, takes its place among the words)
        let st = &b.st;
        let boxed = own_deco.as_ref().is_some_and(|d| d.pre > 0 || d.post > 0);
        out.push(Run { x: String::new(), strut: true, boxed, fz: fz_of(st), fw: if st.font_weight >= 600 { Some(700) } else { None }, ff: st.ff, it: st.italic, lh: lh64(st), deco: deco.cloned(), ..Default::default() });
    }
}

/// Collapse white space across runs as a browser does; drop empty runs.
fn normalise(runs: Vec<Run>) -> Vec<Run> {
    // only real white space collapses (a non-breaking space does not); a run that begins with
    // white space keeps one space when the text before it did not end in one (the space after an
    // inline element); a line break stays as its own run, the text before it loses its trailing
    // space and the text after it its leading one
    fn is_ws(c: char) -> bool {
        matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')
    }
    // white space a page keeps (white-space: pre, pre-wrap, pre-line): its line ends are line
    // breaks; pre and pre-wrap keep each space as it is (non-breaking spaces here, a tab as
    // many as reach the next of every eight columns), none collapsing with another
    let mut kept: Vec<Run> = Vec::with_capacity(runs.len());
    for r in runs {
        if r.br || r.atom.is_some() || r.ws < 2 {
            kept.push(r);
            continue;
        }
        for (i, seg) in r.x.split('\n').enumerate() {
            if i > 0 {
                kept.push(Run { x: "\n".to_string(), br: true, ..Default::default() });
            }
            let seg = seg.trim_end_matches('\r');
            let t = if r.ws == 4 {
                seg.to_string()
            } else {
                let mut t = String::with_capacity(seg.len());
                let mut col = 0usize;
                for ch in seg.chars() {
                    match ch {
                        '\t' => {
                            let n = 8 - col % 8;
                            for _ in 0..n {
                                t.push('\u{a0}');
                            }
                            col += n;
                        }
                        ' ' | '\u{c}' | '\r' => {
                            t.push('\u{a0}');
                            col += 1;
                        }
                        c => {
                            t.push(c);
                            col += 1;
                        }
                    }
                }
                t
            };
            if !t.is_empty() {
                kept.push(Run { x: t, ..r.clone() });
            }
        }
    }
    let runs = kept;
    let mut out: Vec<Run> = Vec::new();
    let mut at_space = true;
    for r in runs {
        if r.strut {
            // an empty inline element: its place among the words, no white space of its own
            out.push(r);
            continue;
        }
        if r.br {
            // the words before it (past any empty element) lose their trailing space
            if let Some(i) = out.iter().rposition(|l| !l.strut) {
                if !out[i].br && out[i].x.ends_with(' ') {
                    let c = out[i].x[..out[i].x.len() - 1].to_string();
                    if c.is_empty() {
                        out.remove(i);
                    } else {
                        out[i].x = c;
                    }
                }
            }
            out.push(r);
            at_space = true;
            continue;
        }
        let raw = r.x.clone();
        let words: Vec<&str> = raw.split(is_ws).filter(|w| !w.is_empty()).collect();
        let mut t = String::new();
        if !words.is_empty() {
            if raw.chars().next().map(is_ws).unwrap_or(false) && !at_space {
                t.push(' ');
            }
            t.push_str(&words.join(" "));
            if raw.chars().last().map(is_ws).unwrap_or(false) {
                t.push(' ');
            }
        } else if !raw.is_empty() && !at_space {
            t.push(' ');
        }
        if t.is_empty() {
            continue;
        }
        at_space = t.ends_with(' ');
        out.push(Run { x: t, ..r });
    }
    // the last words (past any empty element at the end) lose their trailing space
    while let Some(i) = out.iter().rposition(|r| !r.strut) {
        if out[i].br || out[i].x != " " {
            break;
        }
        out.remove(i);
    }
    if let Some(i) = out.iter().rposition(|r| !r.strut) {
        if !out[i].br {
            let trimmed = out[i].x.trim_end_matches(' ').to_string();
            if !trimmed.is_empty() {
                out[i].x = trimmed;
            }
        }
    }
    // only empty elements with no box across: no line at all (a browser's line with nothing on
    // it has no height)
    if out.iter().all(|r| r.strut && !r.boxed) {
        out.clear();
    }
    for r in out.iter_mut() {
        // a non-breaking space a page writes is one space (white space kept by pre and pre-wrap
        // stays as it is: it neither breaks nor collapses)
        if !r.br && r.ws != 2 && r.ws != 3 && r.x.contains('\u{a0}') {
            r.x = r.x.replace('\u{a0}', " ");
        }
    }
    out
}

/// Normalised runs as the lines their line breaks (br) make. A break at the very end makes no
/// empty last line, as in a browser.
fn run_lines(runs: &[Run]) -> Vec<Vec<Run>> {
    let mut lines: Vec<Vec<Run>> = Vec::new();
    let mut cur: Vec<Run> = Vec::new();
    for r in runs {
        if r.br {
            lines.push(std::mem::take(&mut cur));
        } else {
            cur.push(r.clone());
        }
    }
    // the last line, with only empty elements on it (none with a box across), is no line (one a
    // break ends stands on them, as a browser's does)
    if cur.iter().all(|r| r.strut && !r.boxed) {
        cur.clear();
    }
    lines.push(cur);
    if lines.len() > 1 && lines.last().map(|l| l.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    lines
}

/// The widest unbreakable piece of styled runs (min-content of inline text): a word, with the
/// pieces of neighbouring runs that touch it without a space.
fn run_min_width(runs: &[Run]) -> i32 {
    crate::text::ceil64(run_min_width64(runs))
}

/// run_min_width exactly (64ths of a px: letter-spacing is not whole pixels).
fn run_min_width64(runs: &[Run]) -> i64 {
    let (mut best, mut cur) = (0i64, 0i64);
    let edges = deco_edges(runs);
    for (i, r) in runs.iter().enumerate() {
        // an inline element's edges go with its first and last words
        cur += edges[i].0;
        let post = edges[i].1;
        if r.br {
            best = best.max(cur);
            cur = 0;
            continue;
        }
        if let Some(a) = r.atom {
            // a box: a line may break before and after it
            best = best.max(cur + a[1] as i64 * 64 + post);
            cur = 0;
            continue;
        }
        let f = r.style();
        for (j, part) in r.x.split(' ').enumerate() {
            if j > 0 {
                best = best.max(cur);
                cur = 0;
            }
            for (k, piece) in crate::text::hyphen_pieces(part).iter().enumerate() {
                if k > 0 {
                    best = best.max(cur);
                    cur = 0;
                }
                cur += crate::text::width64(piece, f, r.ls);
            }
        }
        cur += post;
    }
    best.max(cur)
}

/// The inline element edges each run carries, in 64ths of a px: (before it, after it) for the
/// first and last runs of each element with a box of its own (Deco).
fn deco_edges(runs: &[Run]) -> Vec<(i64, i64)> {
    let mut out = vec![(0i64, 0i64); runs.len()];
    let mut first: HashMap<i64, usize> = HashMap::new();
    let mut last: HashMap<i64, usize> = HashMap::new();
    for (i, r) in runs.iter().enumerate() {
        if let Some(d) = &r.deco {
            if !r.br {
                first.entry(d.id).or_insert(i);
                last.insert(d.id, i);
            }
        }
    }
    for (i, r) in runs.iter().enumerate() {
        if let Some(d) = &r.deco {
            if first.get(&d.id) == Some(&i) {
                out[i].0 = d.pre as i64 * 64;
            }
            if last.get(&d.id) == Some(&i) {
                out[i].1 = d.post as i64 * 64;
            }
        }
    }
    out
}

/// Runs cut to fit a width, an ellipsis where they stop (in the font of the run it ends).
fn ellipsize_runs(runs: &[Run], w: i32) -> Vec<Run> {
    let w64 = w as i64 * 64;
    let mut out: Vec<Run> = Vec::new();
    let mut used = 0i64;
    for r in runs {
        if r.br {
            continue;
        }
        if let Some(a) = r.atom {
            // a box goes whole or not at all
            if used + a[1] as i64 * 64 > w64 {
                return out;
            }
            used += a[1] as i64 * 64;
            out.push(r.clone());
            continue;
        }
        let f = r.style();
        let dots = crate::text::width64("\u{2026}", f, r.ls);
        let mut kept = String::new();
        for ch in r.x.chars() {
            let mut next = kept.clone();
            next.push(ch);
            if used + crate::text::width64(&next, f, r.ls) + dots > w64 {
                let mut cut = r.clone();
                cut.x = format!("{}\u{2026}", kept);
                out.push(cut);
                return out;
            }
            kept = next;
        }
        used += crate::text::width64(&r.x, f, r.ls);
        out.push(r.clone());
    }
    out
}

fn run_width(runs: &[Run]) -> i32 {
    crate::text::ceil64(run_width64(runs))
}

/// The widest of the lines the runs' line breaks make, exactly (64ths of a px).
fn run_width64(runs: &[Run]) -> i64 {
    let (mut best, mut total) = (0i64, 0i64);
    let edges = deco_edges(runs);
    for (i, r) in runs.iter().enumerate() {
        if r.br {
            best = best.max(total);
            total = 0;
            continue;
        }
        total += r.w64(&r.x) + edges[i].0 + edges[i].1;
    }
    best.max(total)
}

/// Horizontal (padding + borders, margins) of a box in panel px.
fn edges_of(b: &LBox, cbw: i32) -> (i32, i32) {
    let st = &b.st;
    let inner = px(st.padding4[1], cbw) + px(st.padding4[3], cbw) + bw_px(st.border4[1]) + bw_px(st.border4[3]);
    let outer: i32 = [st.margin4[1], st.margin4[3]].iter().filter(|m| **m != BoxLen::Auto).map(|m| px(*m, cbw)).sum();
    (inner, outer)
}

/// Horizontal (padding + borders, margins) of a box exactly (64ths of a panel px): 18px of
/// padding is 23.4 on the panel, as a browser keeps it, not 23.
fn edges64_of(b: &LBox, cbw: i32) -> (i64, i64) {
    let st = &b.st;
    let inner = px64(st.padding4[1], cbw) + px64(st.padding4[3], cbw) + (bw_px(st.border4[1]) + bw_px(st.border4[3])) as i64 * 64;
    let outer: i64 = [st.margin4[1], st.margin4[3]].iter().filter(|m| **m != BoxLen::Auto).map(|m| px64(*m, cbw)).sum();
    (inner, outer)
}

/// A box's padding and borders down (panel px): what a border-box height holds besides its
/// content. Model: layout_model.vedges_of.
fn vedges_of(b: &LBox, cbw: i32) -> i32 {
    let st = &b.st;
    px(st.padding4[0], cbw) + px(st.padding4[2], cbw) + bw_px(st.border4[0]) + bw_px(st.border4[2])
}

fn margins_of(b: &LBox) -> [BoxLen; 4] {
    if b.st.margin_set || b.tag.is_none() {
        return b.st.margin4;
    }
    ua_margin(b.tag.as_deref().unwrap_or(""), b.st.font_size).unwrap_or(b.st.margin4)
}

/// One grid track bound in panel px: a length or a percentage; auto and content sizes 0.
fn track_len(t: &str, w: i32, panel: &Panel) -> i32 {
    let t = t.trim();
    if let Some(p) = t.strip_suffix('%') {
        return p.trim().parse::<f64>().map(|x| (w as f64 * x / 100.0) as i32).unwrap_or(0);
    }
    match css::length(t, ROOT_PX, 0.0, panel) {
        Some(l) => round(l * sc()),
        None => 0,
    }
}

/// A grid template's tracks, one word each: repeat(N, ...) written out N times, minmax(...)
/// kept whole (lowercase).
fn grid_tokens(tpl: &str) -> Vec<String> {
    let t = tpl.trim().to_ascii_lowercase();
    let cs: Vec<char> = t.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        if cs[i].is_whitespace() {
            i += 1;
            continue;
        }
        // a word, up to the white space after it outside brackets
        let mut j = i;
        let mut depth = 0;
        while j < cs.len() && (depth > 0 || !cs[j].is_whitespace()) {
            if cs[j] == '(' {
                depth += 1;
            } else if cs[j] == ')' {
                depth -= 1;
            }
            j += 1;
        }
        let word: String = cs[i..j].iter().collect();
        if let Some(inner) = word.strip_prefix("repeat(").and_then(|w| w.strip_suffix(')')) {
            if let Some((k, rest)) = inner.split_once(',') {
                if let Ok(times) = k.trim().parse::<usize>() {
                    let one = grid_tokens(rest);
                    for _ in 0..times.min(1000) {
                        out.extend(one.iter().cloned());
                    }
                    i = j;
                    continue;
                }
            }
        }
        out.push(word);
        i = j;
    }
    out
}

/// A grid's rows as written (grid-template-rows): the least and the most each may be (64ths of
/// a panel px): a length both; minmax(a, b) its two; auto, fr and the content keywords nothing
/// (the row is as tall as what is in it); a percentage of the grid's own height, if it has one.
fn grid_row_tracks(tpl: &str, avail: Option<i32>) -> Vec<(i64, i64)> {
    let panel = Panel { w: scr_w() as f64, h: scr_h() as f64 };
    let len64 = |t: &str| -> Option<i64> {
        let t = t.trim();
        if let Some(p) = t.strip_suffix('%') {
            return avail.and_then(|h| p.trim().parse::<f64>().ok().map(|v| (h as f64 * 64.0 * v / 100.0) as i64));
        }
        if t.ends_with("fr") || t == "auto" || t.ends_with("content") {
            return None;
        }
        css::length(t, ROOT_PX, 0.0, &panel).map(|l| (l * sc() * 64.0) as i64)
    };
    grid_tokens(tpl)
        .iter()
        .map(|tok| {
            if let Some(inner) = tok.strip_prefix("minmax(").and_then(|s| s.strip_suffix(')')) {
                let (lo, hi) = inner.split_once(',').unwrap_or((inner, ""));
                let lo64 = len64(lo).unwrap_or(0);
                (lo64, len64(hi).unwrap_or(i64::MAX).max(lo64))
            } else {
                match len64(tok) {
                    Some(v) => (v, v),
                    None => (0, i64::MAX),
                }
            }
        })
        .collect()
}

/// A grid's columns when every one is a length (repeat(3, 44px)): their widths, as grid_columns
/// gives them; else none (they share what the grid is given).
fn grid_fixed_cols(tpl: &str) -> Option<Vec<i32>> {
    let panel = Panel { w: scr_w() as f64, h: scr_h() as f64 };
    let toks = grid_tokens(tpl);
    if toks.is_empty() {
        return None;
    }
    toks.iter()
        .map(|t| {
            if t.ends_with('%') || t.ends_with("fr") || t.contains('(') || t == "auto" {
                return None;
            }
            css::length(t, ROOT_PX, 0.0, &panel).map(|l| round(l * sc()))
        })
        .collect()
}

/// The row a grid item is put on (grid-row, or its start: a line number, then "/ span N" or "/
/// end"): (first row from 0, rows it spans); none when the flow places it.
fn grid_row_of(st: &Computed) -> Option<(i32, i32)> {
    let spec = st.grid_row.as_deref()?;
    let (a, b) = match spec.split_once('/') {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (spec.trim(), None),
    };
    let start = a.parse::<i32>().ok().filter(|v| *v >= 1)?;
    let span = match b {
        Some(bb) => match bb.strip_prefix("span") {
            Some(sp) => sp.trim().parse::<i32>().unwrap_or(1).max(1),
            None => bb.parse::<i32>().ok().map(|e| e.saturating_sub(start).max(1)).unwrap_or(1),
        },
        None => 1,
    };
    Some((start - 1, span.min(1000)))
}

/// A grid item's alignment as a number: 0 stretch (normal, and anything else), 1 center, 2 start,
/// 3 end.
fn grid_side(v: Option<&str>) -> u8 {
    match v.unwrap_or("") {
        "center" => 1,
        "start" | "flex-start" | "self-start" | "left" | "baseline" => 2,
        "end" | "flex-end" | "self-end" | "right" => 3,
        _ => 0,
    }
}

/// A computed box length in 64ths of a panel px, as a browser keeps it (its layout units: cut
/// toward zero, not rounded to the pixel). Model: px64.
fn px64(x: BoxLen, cbw: i32) -> i64 {
    match x {
        BoxLen::Pct(p) => (cbw as f64 * p / 100.0 * 64.0) as i64,
        BoxLen::Auto => 0,
        BoxLen::Px(v) => (v * sc() * 64.0) as i64,
        BoxLen::Lin(a, p) => ((a * sc() + cbw as f64 * p / 100.0) * 64.0) as i64,
        BoxLen::Pick(..) => px(x, cbw) as i64 * 64,
    }
}

/// A block's own top margin (64ths of a px) when it is a length (a percentage's is not met).
fn kmt64_of(b: &LBox) -> i64 {
    match margins_of(b)[0] {
        BoxLen::Px(v) => (v * sc() * 64.0) as i64,
        _ => 0,
    }
}

/// A block's top margin as the flow it sits in sees it (64ths of a px): met by its first child's
/// when nothing stands between them, the larger one standing for both (a browser's margin
/// collapsing).
fn eff_mt64(b: &LBox) -> i64 {
    let mt = kmt64_of(b);
    if top_open(b) {
        if let Some(k) = first_flow_block(b) {
            return mt.max(eff_mt64(k));
        }
    }
    mt
}

/// v (64ths of a px) to the whole pixel it falls in, a browser's way (half up)
fn r64(v: i64) -> i32 {
    crate::text::round64(v)
}

fn vmargins(b: &LBox, cbw: i32) -> i32 {
    let m = margins_of(b);
    px(m[0], cbw) + px(m[2], cbw)
}

/// Whether a box lays out its content as a world of its own (a formatting context: a flex,
/// grid or table box, an inline block, a box that clips or scrolls, one out of the flow, a
/// control or a picture): its margins never meet its children's.
fn own_context(b: &LBox) -> bool {
    let d = disp_of(b);
    let clips = |o: &Option<String>| o.as_deref().map(|v| v != "clip").unwrap_or(false);
    b.atomic || b.tag.is_none() || !(d.is_empty() || d == "block" || d == "list-item") || clips(&b.st.ovx) || clips(&b.st.ovy) || out_of_flow(b)
}

/// An inline box with a control or picture somewhere inside it.
fn has_atom_inside(bx: &LBox) -> bool {
    bx.kids.iter().any(|k| (k.atomic || (k.text.is_none() && has_atom_inside(k))) && !out_of_flow(k))
}

/// The first box in a block's flow when it is a block box (its top margin can meet the
/// block's); none when text or an inline box comes first (white space alone is nothing).
fn first_flow_block(b: &LBox) -> Option<&LBox> {
    for k in &b.kids {
        if out_of_flow(k) {
            continue;
        }
        if k.inline {
            if k.atomic || has_atom_inside(k) {
                return None;
            }
            let mut runs = Vec::new();
            runs_of(k, &mut runs);
            if normalise(runs).is_empty() {
                continue;
            }
            return None;
        }
        return Some(k);
    }
    None
}

fn zero_len(v: BoxLen) -> bool {
    matches!(v, BoxLen::Px(x) | BoxLen::Pct(x) if x == 0.0)
}

/// Whether a block's top margin meets its first child's: nothing between them (no border, no
/// padding, no context of its own).
fn top_open(b: &LBox) -> bool {
    !own_context(b) && bw_px(b.st.border4[0]) == 0 && zero_len(b.st.padding4[0])
}

fn pack(c: Rgba, under: Rgba) -> u32 {
    let c = if c.3 < 1.0 { over(c, under) } else { c };
    ((c.0 as u32) << 16) | ((c.1 as u32) << 8) | (c.2 as u32)
}

/// The box tree from the page's root, with computed styles by document index.
/// How many elements are inside an element (its whole subtree, itself not counted): the
/// styles list numbers every element in document order, so a skipped subtree skips this many.
fn elements_in(el: &El) -> usize {
    el.kids.iter().map(|k| if let Node::El(e) = k { 1 + elements_in(e) } else { 0 }).sum()
}

/// An svg element with what the page's stylesheets say of its shapes' paint (fill, stroke and the
/// rest) written onto each shape as attributes, which the drawing reads. Stylesheet values win
/// over the shape's own attributes; an inline style still wins over both. `at` is the element's
/// place among the computed styles (document order).
fn svg_styled(el: &El, styles: &[Computed], at: usize) -> El {
    fn put(e: &mut El, styles: &[Computed], at: &mut usize) {
        if let Some(st) = styles.get(*at) {
            for (k, v) in st.svg.iter() {
                match e.attrs.iter_mut().find(|(n, _)| n == k) {
                    Some(slot) => slot.1 = v.clone(),
                    None => e.attrs.push((k.clone(), v.clone())),
                }
            }
        }
        *at += 1;
        for kid in e.kids.iter_mut() {
            if let Node::El(ke) = kid {
                put(ke, styles, at);
            }
        }
    }
    let mut out = el.clone();
    let mut n = at;
    put(&mut out, styles, &mut n);
    // <use>: the pieces it names drawn in its place (an icon from the page's sprite)
    let port = viewport_of(&out).unwrap_or((24.0, 24.0));
    expand_uses(&mut out, port, 0);
    out
}

thread_local! {
    /// the page's SVG pieces by id (its symbols, what its sprites hold), for <use>; the sprite
    /// files its <use> elements name (read once a layout); the page's static folders
    static SPRITES: std::cell::RefCell<HashMap<String, El>> = std::cell::RefCell::new(HashMap::new());
    static SPRITE_FILES: std::cell::RefCell<HashMap<String, HashMap<String, El>>> = std::cell::RefCell::new(HashMap::new());
    static SPRITE_DIRS: std::cell::RefCell<Vec<(String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The SVG pieces with an id in a document (inside an <svg>), at most `budget` elements copied.
fn svg_ids(el: &El, in_svg: bool, out: &mut HashMap<String, El>, budget: &mut usize) {
    let here = in_svg || el.tag == "svg";
    if here && *budget > 0 {
        if let Some(id) = el.attr("id").filter(|i| !i.is_empty()) {
            if !out.contains_key(id) {
                *budget = budget.saturating_sub(elements_in(el) + 1);
                out.insert(id.to_string(), el.clone());
            }
        }
    }
    for k in &el.kids {
        if let Node::El(e) = k {
            svg_ids(e, here, out, budget);
        }
    }
}

/// The page's SVG pieces, for its <use> elements (once a layout, before the boxes are built).
fn sprites_from(doc: &crate::html::Doc, dirs: &[(String, String)]) {
    let mut ids = HashMap::new();
    let mut budget = 20_000usize;
    svg_ids(&doc.root, false, &mut ids, &mut budget);
    SPRITES.with(|s| *s.borrow_mut() = ids);
    SPRITE_FILES.with(|f| f.borrow_mut().clear());
    SPRITE_DIRS.with(|d| *d.borrow_mut() = dirs.to_vec());
}

/// A piece of one of the page's own SVG files (icons.svg#play), the file read once a layout.
fn sprite_file_piece(file: &str, id: &str) -> Option<El> {
    let key = file.split('?').next().unwrap_or("").to_string();
    let known = SPRITE_FILES.with(|f| f.borrow().contains_key(&key));
    if !known {
        let dirs = SPRITE_DIRS.with(|d| d.borrow().clone());
        let mut ids = HashMap::new();
        if let Some(text) = crate::css::read_static(&key, &dirs).filter(|t| t.len() <= 2 * 1024 * 1024) {
            let doc = crate::html::parse(&text);
            let mut budget = 20_000usize;
            svg_ids(&doc.root, false, &mut ids, &mut budget);
        }
        SPRITE_FILES.with(|f| {
            let mut f = f.borrow_mut();
            if f.len() < 16 {
                f.insert(key.clone(), ids);
            }
        });
    }
    SPRITE_FILES.with(|f| f.borrow().get(&key).and_then(|m| m.get(id).cloned()))
}

/// An SVG element's viewBox (x, y, w, h).
fn viewbox_of(e: &El) -> Option<[f64; 4]> {
    let v = e.attr("viewbox").or_else(|| e.attr("viewBox"))?;
    let n: Vec<f64> = v.split(|c: char| c == ',' || c.is_whitespace()).filter(|t| !t.is_empty()).filter_map(|t| t.parse().ok()).collect();
    if n.len() == 4 && n[2] > 0.0 && n[3] > 0.0 {
        Some([n[0], n[1], n[2], n[3]])
    } else {
        None
    }
}

/// The size of the viewport an <svg> makes for what is in it, in its own units.
fn viewport_of(e: &El) -> Option<(f64, f64)> {
    if let Some(vb) = viewbox_of(e) {
        return Some((vb[2], vb[3]));
    }
    let num = |k: &str| e.attr(k).filter(|v| !v.contains('%')).and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok());
    match (num("width"), num("height")) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some((w, h)),
        _ => None,
    }
}

/// <use> in an inline SVG, as a browser draws it: the piece it names (#id in this page, or
/// file.svg#id among the page's own files) drawn in its place: a symbol scaled from its viewBox
/// into the use's box (the viewport around it when the use gives none), anything else moved by
/// the use's x and y. Pieces that use others are followed four deep.
fn expand_uses(e: &mut El, port: (f64, f64), depth: u32) {
    for kid in e.kids.iter_mut() {
        let Node::El(k) = kid else { continue };
        if k.tag == "use" {
            if depth < 4 {
                if let Some(g) = use_piece(k, port) {
                    *k = g;
                    expand_uses(k, port, depth + 1);
                }
            }
            continue;
        }
        let p = if k.tag == "svg" { viewport_of(k).unwrap_or(port) } else { port };
        expand_uses(k, p, depth);
    }
}

fn use_piece(u: &El, port: (f64, f64)) -> Option<El> {
    let href = u.attr("href").or_else(|| u.attr("xlink:href"))?.trim().to_string();
    let (file, id) = href.split_once('#')?;
    if id.is_empty() {
        return None;
    }
    let target = if file.is_empty() { SPRITES.with(|s| s.borrow().get(id).cloned()) } else { sprite_file_piece(file, id) }?;
    let num = |k: &str| u.attr(k).filter(|v| !v.contains('%')).and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok());
    let (x, y) = (num("x").unwrap_or(0.0), num("y").unwrap_or(0.0));
    let boxed = target.tag == "symbol" || target.tag == "svg";
    let place = match (boxed, viewbox_of(&target)) {
        (true, Some([vx, vy, vw, vh])) => {
            // the symbol's viewBox fitted into the use's box, in the middle (xMidYMid meet)
            let (w, h) = (num("width").unwrap_or(port.0), num("height").unwrap_or(port.1));
            let s = (w / vw).min(h / vh);
            format!("matrix({} 0 0 {} {} {})", s, s, x + (w - vw * s) / 2.0 - vx * s, y + (h - vh * s) / 2.0 - vy * s)
        }
        _ => format!("translate({} {})", x, y),
    };
    let mut attrs: Vec<(String, String)> = u.attrs.iter().filter(|(k, _)| !["href", "xlink:href", "x", "y", "width", "height", "id"].contains(&k.as_str())).cloned().collect();
    let transform = match attrs.iter().position(|(k, _)| k == "transform") {
        Some(i) => format!("{} {}", attrs.remove(i).1, place),
        None => place,
    };
    attrs.push(("transform".to_string(), transform));
    let kids = if boxed {
        target.kids.clone()
    } else {
        let mut t = target.clone();
        t.attrs.retain(|(k, _)| k != "id");
        vec![Node::El(t)]
    };
    Some(El { tag: "g".to_string(), attrs, kids })
}

pub fn build(el: &El, styles: &[Computed], idx: &mut usize, count: &mut usize) -> Option<LBox> {
    let i = *idx;
    *idx += 1;
    let st0: Box<Computed> = Box::new(styles.get(i).cloned().unwrap_or_else(css::root_style));
    if st0.hidden {
        *idx += elements_in(el); // its subtree's styles are passed over with it
        return None;
    }
    // a frame the page's runtime shows (data-cv "fN": an iframe of one of this device's own
    // pages, whose page the engine draws in its box) is a box as a canvas is; any other iframe
    // shows nothing here
    let shown_frame = el.tag == "iframe" && el.attr("data-cv").map(frame_id).unwrap_or(false);
    let tag = if shown_frame { "canvas" } else { el.tag.as_str() };
    let disp = st0.display.clone().unwrap_or_else(|| if BLOCK.contains(&tag) { "block".to_string() } else { "inline".to_string() });
    if disp == "none" || SKIP.contains(&tag) {
        *idx += elements_in(el);
        return None;
    }
    if tag == "input" && el.attr("type").map(|t| t.eq_ignore_ascii_case("hidden")).unwrap_or(false) {
        *idx += elements_in(el);
        return None;
    }
    // an audio element shows only with its controls (a browser's own style hides one without)
    if tag == "audio" && el.attr("controls").is_none() {
        *idx += elements_in(el);
        return None;
    }
    let mut st = if ATOMIC.contains(&tag) { Box::new(control_style(tag, &el.attrs, &st0)) } else { st0 };
    // the boxes its ::before and ::after generate (a picture, a field or a control has none)
    let (before, after) = (st.before.take(), st.after.take());
    // a flex or grid box that sits in a line of text: flex or grid inside, one piece outside
    let inner: Option<&str> = match disp.as_str() {
        "inline-flex" => Some("flex"),
        "inline-grid" => Some("grid"),
        "inline-table" => Some("table"),
        _ => None,
    };
    if let Some(d) = inner {
        st.display = Some(d.to_string());
    }
    let mut b = LBox {
        tag: Some(tag.to_string()),
        attrs: el.attrs.clone(),
        inline: disp.starts_with("inline"),
        atomic: ATOMIC.contains(&tag) || disp == "inline-block" || inner.is_some(),
        st,
        kids: Vec::new(),
        text: None,
        id: NEXT_BOX_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        options: Vec::new(),
        inner_text: String::new(),
        svg: if tag == "svg" { Some(svg_styled(el, styles, i)) } else { None },
    };
    if ["select", "textarea", "img", "input", "svg", "canvas", "audio"].contains(&tag) {
        if tag == "select" {
            fn opts(el: &El, out: &mut Vec<(String, bool)>) {
                for k in &el.kids {
                    if let Node::El(e) = k {
                        if e.tag == "option" {
                            out.push((el_text(e), e.attr("selected").is_some()));
                        } else {
                            opts(e, out);
                        }
                    }
                }
            }
            opts(el, &mut b.options);
        }
        if tag == "textarea" {
            b.inner_text = el_text(el);
        }
        // options, an SVG's shapes and the like are the box's own data, not boxes
        *idx += elements_in(el);
        return Some(b);
    }
    if let Some(ps) = before {
        *count += 1;
        b.kids.extend(pseudo_box(*ps));
    }
    for k in &el.kids {
        if *count > MAX_BOXES {
            // past the box limit: the rest are left out, their styles passed over all the same
            if let Node::El(e) = k {
                *idx += 1 + elements_in(e);
            }
            continue;
        }
        match k {
            Node::Text(t) => {
                if !t.is_empty() {
                    b.kids.push(LBox { tag: None, attrs: Vec::new(), st: b.st.clone(), kids: Vec::new(), text: Some(t.clone()), inline: true, atomic: false, options: Vec::new(), inner_text: String::new(), svg: None, id: 0 });
                }
            }
            Node::El(e) => {
                *count += 1;
                if let Some(kb) = build(e, styles, idx, count) {
                    b.kids.push(kb);
                }
            }
        }
    }
    if let Some(ps) = after {
        *count += 1;
        b.kids.extend(pseudo_box(*ps));
    }
    // the children of a flex or grid container are blocks (CSS blockifies them), from the
    // start: every measurement of this box sees them so, as the reference's final pass does
    if disp.ends_with("flex") || disp.ends_with("grid") {
        for k in b.kids.iter_mut() {
            if k.text.is_none() {
                k.inline = false;
            }
        }
    } else {
        for k in b.kids.iter_mut() {
            if holds_block(k) {
                let own = std::mem::replace(k, LBox { tag: None, attrs: Vec::new(), st: Box::new(css::root_style()), kids: Vec::new(), text: None, inline: true, atomic: false, options: Vec::new(), inner_text: String::new(), svg: None, id: 0 });
                *k = split_inline(own);
            }
        }
    }
    Some(b)
}

/// Whether an inline element has a block among its children (a link round a card's parts).
fn holds_block(k: &LBox) -> bool {
    k.text.is_none() && k.inline && !k.atomic && k.kids.iter().any(|g| g.text.is_none() && !g.inline && !out_of_flow(g))
}

/// An inline element with a block in it, as a browser splits it: the block across the width like
/// any other, and its words before, between and after its blocks in lines of their own, which keep
/// the element's look (its background, borders and padding are its words', not the blocks'). The
/// whole stays the element: its link, its place, how much it shows. One taken out of the flow is a
/// block with its own look.
fn split_inline(mut k: LBox) -> LBox {
    if out_of_flow(&k) {
        k.inline = false;
        return k;
    }
    let kids = std::mem::take(&mut k.kids);
    let mut out = anon_box(&k, Vec::new());
    let mut words: Vec<LBox> = Vec::new();
    let line = |words: &mut Vec<LBox>, out: &mut LBox| {
        let blank = words.iter().all(|w| w.text.as_deref().map(|t| t.trim().is_empty()).unwrap_or(false));
        let took = std::mem::take(words);
        if !blank {
            let mut st = k.st.clone();
            (st.fade, st.position) = (0, None);
            out.kids.push(LBox { tag: k.tag.clone(), attrs: Vec::new(), st, kids: took, text: None, inline: true, atomic: false, options: Vec::new(), inner_text: String::new(), svg: None, id: 0 });
        }
    };
    for g in kids {
        if g.text.is_none() && !g.inline && !out_of_flow(&g) {
            line(&mut words, &mut out);
            out.kids.push(g);
        } else {
            words.push(g);
        }
    }
    line(&mut words, &mut out);
    out.st.fade = k.st.fade;
    out.st.position = k.st.position.clone();
    (out.st.pos_top, out.st.pos_right, out.st.pos_bottom, out.st.pos_left) = (k.st.pos_top, k.st.pos_right, k.st.pos_bottom, k.st.pos_left);
    out.st.z = k.st.z;
    out.tag = k.tag;
    out.attrs = k.attrs;
    out.id = k.id;
    out
}

/// sin and cos of an angle in degrees (exact at the quarter turns: a gradient straight down
/// has no sideways part at all).
fn sin_cos_deg(d: f64) -> (f64, f64) {
    let m = d.rem_euclid(360.0);
    if m == 0.0 {
        (0.0, 1.0)
    } else if m == 90.0 {
        (1.0, 0.0)
    } else if m == 180.0 {
        (0.0, -1.0)
    } else if m == 270.0 {
        (-1.0, 0.0)
    } else {
        let r = m * std::f64::consts::PI / 180.0;
        (r.sin(), r.cos())
    }
}

/// A gradient layer as the canvas paints it, for a tile (or a box) wf by hf: a linear one along
/// its angle across the tile (the line long enough to reach its corners), a radial one from its
/// centre out to its ending shape (its size from the tile's sides or corners, or as written); its
/// stops placed as a browser places them (the first at the start, the last at the end, none
/// before the one before it, the ones with no place spread evenly). None: nothing to paint.
/// Model: layout_model.grad_paint.
fn grad_paint(g: &css::Grad, wf: f64, hf: f64) -> Option<crate::gfx::GradPaint> {
    let s = sc();
    let at = |l: &css::GLen, of: f64| -> f64 {
        match l {
            css::GLen::Pct(p) => of * p / 100.0,
            css::GLen::Px(v) => v * s,
            css::GLen::Lin(a, p) => of * p / 100.0 + a * s,
        }
    };
    let mut gp = crate::gfx::GradPaint { radial: false, sin: 0.0, cos: 1.0, len: 1.0, cx: 0.0, cy: 0.0, rx: 1.0, ry: 1.0, repeating: g.repeating, stops: Vec::new() };
    let ray = match g.radial {
        None => {
            let (sn, cs) = match g.dir {
                css::GDir::Deg(d) => sin_cos_deg(d),
                css::GDir::Corner(sx, sy) => {
                    let d = (hf * hf + wf * wf).sqrt();
                    (sx as f64 * hf / d, -(sy as f64) * wf / d)
                }
            };
            gp.sin = sn;
            gp.cos = cs;
            gp.len = (wf * sn).abs() + (hf * cs).abs();
            if gp.len <= 0.0 {
                return None;
            }
            gp.len
        }
        Some((circle, size, ax, ay)) => {
            gp.radial = true;
            gp.cx = at(&ax, wf);
            gp.cy = at(&ay, hf);
            let (l, rt, t, b) = (gp.cx.abs(), (wf - gp.cx).abs(), gp.cy.abs(), (hf - gp.cy).abs());
            let corner = |cx_: f64, cy_: f64| -> (f64, f64) {
                if circle {
                    let m = (cx_ * cx_ + cy_ * cy_).sqrt();
                    (m, m)
                } else {
                    (cx_ * std::f64::consts::SQRT_2, cy_ * std::f64::consts::SQRT_2)
                }
            };
            let (rx, ry) = match size {
                css::RSize::ClosestSide => {
                    if circle {
                        let m = l.min(rt).min(t).min(b);
                        (m, m)
                    } else {
                        (l.min(rt), t.min(b))
                    }
                }
                css::RSize::FarthestSide => {
                    if circle {
                        let m = l.max(rt).max(t).max(b);
                        (m, m)
                    } else {
                        (l.max(rt), t.max(b))
                    }
                }
                css::RSize::ClosestCorner => corner(l.min(rt), t.min(b)),
                css::RSize::FarthestCorner => corner(l.max(rt), t.max(b)),
                css::RSize::Len(a, b2) => {
                    if circle {
                        let m = at(&a, wf);
                        (m, m)
                    } else {
                        (at(&a, wf), at(&b2, hf))
                    }
                }
            };
            if rx <= 0.0 || ry <= 0.0 {
                return None;
            }
            gp.rx = rx;
            gp.ry = ry;
            rx
        }
    };
    let n = g.stops.len();
    let mut pos: Vec<Option<f64>> = g
        .stops
        .iter()
        .map(|(_, p)| {
            p.map(|l| match l {
                css::GLen::Pct(v) => v / 100.0,
                css::GLen::Px(v) => v * s / ray,
                css::GLen::Lin(a, p) => p / 100.0 + a * s / ray,
            })
        })
        .collect();
    if pos[0].is_none() {
        pos[0] = Some(0.0);
    }
    if pos[n - 1].is_none() {
        pos[n - 1] = Some(1.0);
    }
    let mut most = f64::MIN;
    for p in pos.iter_mut() {
        if let Some(v) = p {
            if *v < most {
                *v = most;
            }
            most = most.max(*v);
        }
    }
    let mut i = 0;
    while i < n {
        if pos[i].is_none() {
            let a = i - 1;
            let mut b = i;
            while pos[b].is_none() {
                b += 1;
            }
            let (pa, pb) = (pos[a].unwrap_or(0.0), pos[b].unwrap_or(1.0));
            for (k, p) in pos.iter_mut().enumerate().take(b).skip(i) {
                *p = Some(pa + (pb - pa) * (k - a) as f64 / (b - a) as f64);
            }
            i = b;
        } else {
            i += 1;
        }
    }
    gp.stops = g.stops.iter().zip(pos.iter()).map(|((c, _), p)| (p.unwrap_or(0.0), [c.0 as f64 * c.3, c.1 as f64 * c.3, c.2 as f64 * c.3, c.3])).collect();
    Some(gp)
}

/// The boxes a background is placed in and drawn in (on the screen): its border box, padding box
/// and content box, each with its corners' radius.
#[derive(Clone, Copy)]
struct BgBoxes {
    border: (i32, i32, i32, i32, i32),
    pad: (i32, i32, i32, i32, i32),
    content: (i32, i32, i32, i32, i32),
    /// the screen the page is seen in, at its top (what a layer fixed to the screen is placed
    /// against: background-attachment: fixed)
    view: (i32, i32, i32, i32, i32),
}

/// A background layer laid out on the screen (device px, in fractions): its tile's size, where
/// its grid of tiles starts, and from one tile to the next across and down (with how many there
/// are: None as many as it takes; no step: it does not repeat that way).
#[derive(Clone, Copy, Debug)]
struct BgTiles {
    tw: f64,
    th: f64,
    ox: f64,
    oy: f64,
    rx: Option<(f64, Option<i64>)>,
    ry: Option<(f64, Option<i64>)>,
}

/// A layer laid out as CSS Backgrounds 3 lays it out in its positioning area (x, y, w, h): its
/// tile's size from background-size (cover and contain, lengths, percentages of the area; auto
/// from the picture's own size and shape, a gradient having neither: the area's), round making a
/// whole number of tiles fit, its place from background-position (from a side by a length, or a
/// percentage of the room the tile leaves), space spreading whole tiles over the area. None where
/// the tile has no size. Model: layout_model.bg_tiles.
fn bg_tiles(g: &css::BgGeo, area: (f64, f64, f64, f64), own: Option<(f64, f64)>) -> Option<BgTiles> {
    let (ax, ay, aw, ah) = area;
    if !(aw > 0.0 && ah > 0.0) {
        return None;
    }
    let s = sc();
    let len = |l: &css::GLen, of: f64| -> f64 {
        match l {
            css::GLen::Pct(p) => of * p / 100.0,
            css::GLen::Px(v) => v * s,
            css::GLen::Lin(a, p) => of * p / 100.0 + a * s,
        }
    };
    let own = own.filter(|(w, h)| *w > 0.0 && *h > 0.0);
    let ratio = own.map(|(w, h)| w / h);
    let (mut tw, mut th) = match g.fit {
        1 | 2 => match own {
            Some((iw, ih)) => {
                let k = if g.fit == 1 { (aw / iw).min(ah / ih) } else { (aw / iw).max(ah / ih) };
                (iw * k, ih * k)
            }
            None => (aw, ah),
        },
        _ => match (g.w, g.h) {
            (Some(w), Some(h)) => (len(&w, aw), len(&h, ah)),
            (Some(w), None) => {
                let w = len(&w, aw);
                (w, ratio.map(|r| w / r).unwrap_or(ah))
            }
            (None, Some(h)) => {
                let h = len(&h, ah);
                (ratio.map(|r| h * r).unwrap_or(aw), h)
            }
            (None, None) => own.unwrap_or((aw, ah)),
        },
    };
    if !(tw > 0.0 && th > 0.0) {
        return None;
    }
    let (repx, repy) = g.rep;
    if repx == 2 {
        let nw = aw / (aw / tw).round().max(1.0);
        if repy != 2 && g.fit == 0 && g.h.is_none() {
            th *= nw / tw;
        }
        tw = nw;
    }
    if repy == 2 {
        let nh = ah / (ah / th).round().max(1.0);
        if repx != 2 && g.fit == 0 && g.w.is_none() {
            tw *= nh / th;
        }
        th = nh;
    }
    let place = |a: &(bool, css::GLen), room: f64, tile: f64| -> f64 {
        let off = len(&a.1, room - tile);
        if a.0 {
            room - tile - off
        } else {
            off
        }
    };
    let mut ox = ax + place(&g.x, aw, tw);
    let mut oy = ay + place(&g.y, ah, th);
    let step = |rep: u8, room: f64, tile: f64, o: &mut f64, start: f64| -> Option<(f64, Option<i64>)> {
        match rep {
            1 => None,
            3 => {
                let n = (room / tile).floor();
                if n >= 2.0 {
                    *o = start;
                    Some((tile + (room - n * tile) / (n - 1.0), Some(n as i64)))
                } else {
                    None
                }
            }
            _ => Some((tile, None)),
        }
    };
    let rx = step(repx, aw, tw, &mut ox, ax);
    let ry = step(repy, ah, th, &mut oy, ay);
    Some(BgTiles { tw, th, ox, oy, rx, ry })
}

/// A layer's positioning area (background-origin; the screen for one fixed to it) and painting
/// area (background-clip: a border box's background is drawn in its padding box here, under its
/// border in a browser), each (x, y, w, h, corner radius).
fn bg_areas(g: &css::BgGeo, b: &BgBoxes) -> ((i32, i32, i32, i32, i32), (i32, i32, i32, i32, i32)) {
    let origin = match g.origin {
        _ if g.fixed => b.view,
        1 => b.border,
        2 => b.content,
        _ => b.pad,
    };
    let clip = if g.clip == 2 { b.content } else { b.pad };
    (origin, clip)
}

/// One gradient layer of a box: over its whole padding box as before where its size, place and
/// repeat leave it so (as it always was), else in tiles (gradient_tiles). Model:
/// layout_model.paint_grad.
fn paint_grad(cx: &mut Ctx, st: &Computed, g: &css::Grad, b: &BgBoxes) {
    let geo = st.bg_geo.get(g.layer).copied().unwrap_or(css::BG_GEO);
    let whole = geo.fit == 0 && geo.w.is_none() && geo.h.is_none() && geo.origin == 0 && geo.clip != 2 && !geo.fixed && geo.rep.0 != 3 && geo.rep.1 != 3 && geo.x == (false, css::GLen::Pct(0.0)) && geo.y == (false, css::GLen::Pct(0.0));
    if whole {
        let (x, y, w, h, r) = b.pad;
        if w <= 0 || h <= 0 {
            return;
        }
        if let Some(gp) = grad_paint(g, w as f64, h as f64) {
            cx.cv.gradient(x, y, w, h, r, &gp);
        }
        return;
    }
    let (o, c) = bg_areas(&geo, b);
    let Some(t) = bg_tiles(&geo, (o.0 as f64, o.1 as f64, o.2 as f64, o.3 as f64), None) else { return };
    let Some(gp) = grad_paint(g, t.tw, t.th) else { return };
    // one tile over all of the painting area it reaches (it does not repeat, or one tile covers
    // the area): drawn once, from the whole pixel nearest its corner, as Chrome draws a single
    // tile; else tiled as Chrome tiles a gradient (gradient_bitmap)
    let covers = |o: f64, size: f64, rep: Option<(f64, Option<i64>)>, lo: i32, len: i32| -> bool {
        match rep {
            None => true,
            Some(_) => o <= lo as f64 + 1e-6 && o + size >= (lo + len) as f64 - 1e-6,
        }
    };
    if covers(t.ox, t.tw, t.rx, c.0, c.2) && covers(t.oy, t.th, t.ry, c.1, c.3) {
        let (sx, sy) = ((t.ox + 0.5).floor(), (t.oy + 0.5).floor());
        cx.cv.gradient_tiles(c.0, c.1, c.2, c.3, c.4, &gp, (sx, sy, t.tw, t.th), (None, None));
    } else {
        cx.cv.gradient_bitmap(c.0, c.1, c.2, c.3, c.4, &gp, (t.ox, t.oy, t.tw, t.th), (t.rx, t.ry));
    }
}

/// The box a ::before or ::after generates: a span of its own style (inline unless its display
/// says otherwise) holding the text its content gives, first or last among the element's
/// children. Nothing in the page's scripts sees it, as in a browser.
fn pseudo_box(ps: Computed) -> Option<LBox> {
    let text = ps.gen.clone().unwrap_or_default();
    let disp = ps.display.clone().unwrap_or_else(|| "inline".to_string());
    if disp == "none" {
        return None;
    }
    let inner: Option<&str> = match disp.as_str() {
        "inline-flex" => Some("flex"),
        "inline-grid" => Some("grid"),
        "inline-table" => Some("table"),
        _ => None,
    };
    let mut st = Box::new(ps);
    if let Some(d) = inner {
        st.display = Some(d.to_string());
    }
    let mut b = LBox {
        tag: Some("span".to_string()),
        attrs: Vec::new(),
        inline: disp.starts_with("inline"),
        atomic: disp == "inline-block" || inner.is_some(),
        st,
        kids: Vec::new(),
        text: None,
        id: NEXT_BOX_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        options: Vec::new(),
        inner_text: String::new(),
        svg: None,
    };
    if !text.is_empty() {
        b.kids.push(LBox { tag: None, attrs: Vec::new(), st: b.st.clone(), kids: Vec::new(), text: Some(text), inline: true, atomic: false, options: Vec::new(), inner_text: String::new(), svg: None, id: 0 });
    }
    Some(b)
}

/// The page's images through the app's static folders (as the server reads stylesheets),
/// decoded with the engine's own PNG and JPEG decoders; scaled copies kept per size.
pub struct ImageStore {
    dirs: Vec<(String, String)>,
    imgs: HashMap<String, Option<(usize, usize, Vec<u8>)>>,
    /// pictures that are SVG (a .svg file, a data: address of one): drawn as shapes at the size
    /// they are shown at (None: an SVG that could not be read)
    svgs: HashMap<String, Option<El>>,
    scaled: HashMap<(String, i32, i32), Vec<u8>>,
    /// a web page's pictures decoded so far, in bytes (they stop at WEB_IMAGE_BUDGET)
    web_bytes: usize,
}

/// What a web page's pictures may take decoded, all together.
pub const WEB_IMAGE_BUDGET: usize = 160 * 1024 * 1024;

/// The web window's pictures, decoded and scaled, kept from one layout pass to the next while
/// its page is shown (a pass would otherwise decode every picture again: each time pictures come
/// in, and each time anything on the page changes). Forgotten when another page is shown and
/// when the window closes.
static WEB_PICTURES: std::sync::Mutex<Option<HashMap<u64, ImageStore>>> = std::sync::Mutex::new(None);

fn web_pictures_take(dirs: &[(String, String)]) -> Option<ImageStore> {
    let sid = crate::browse::sid_of(dirs)?;
    let mut g = WEB_PICTURES.lock().ok()?;
    g.as_mut()?.remove(&sid)
}

fn web_pictures_keep(store: ImageStore) {
    if let Some(sid) = crate::browse::sid_of(&store.dirs) {
        if let Ok(mut g) = WEB_PICTURES.lock() {
            g.get_or_insert_with(HashMap::new).insert(sid, store);
        }
    }
}

/// The window's kept pictures, gone (another page shown, or the window closed).
pub fn web_pictures_forget(sid: u64) {
    if let Ok(mut g) = WEB_PICTURES.lock() {
        if let Some(m) = g.as_mut() {
            m.remove(&sid);
        }
    }
}

impl ImageStore {
    pub fn new(dirs: &[(String, String)]) -> ImageStore {
        ImageStore { dirs: dirs.to_vec(), imgs: HashMap::new(), svgs: HashMap::new(), scaled: HashMap::new(), web_bytes: 0 }
    }

    /// An address of the app's own (this device's, its host left off) as a path; any other as it is.
    fn local(src: &str) -> String {
        let mut src = src.trim().to_string();
        for pre in ["http://127.0.0.1", "https://127.0.0.1", "http://localhost", "https://localhost", "//127.0.0.1", "//localhost"].iter() {
            if src.to_ascii_lowercase().starts_with(pre) {
                let rest = &src[pre.len()..];
                let rest = rest.trim_start_matches(|c: char| c == ':' || c.is_ascii_digit());
                if rest.starts_with('/') {
                    src = rest.to_string();
                }
                break;
            }
        }
        src
    }

    fn path(&self, src: &str) -> Option<String> {
        let src = ImageStore::local(src).split('?').next().unwrap_or("").to_string();
        if src.contains("..") {
            return None;
        }
        for (prefix, d) in &self.dirs {
            let pre = format!("{}/", prefix.trim_end_matches('/'));
            if let Some(rest) = src.strip_prefix(&pre) {
                let p = format!("{}/{}", d.trim_end_matches('/'), rest);
                if std::path::Path::new(&p).is_file() {
                    return Some(p);
                }
            }
        }
        None
    }

    /// The picture as SVG, when it is one: a .svg of the page's own files or the web page's, a
    /// data: address of one (read once; None for any other picture).
    fn svg_of(&mut self, src: &str) -> Option<&El> {
        if !self.svgs.contains_key(src) {
            let t = src.trim();
            let data = data_address(t);
            let named_svg = t.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase().ends_with(".svg");
            let bytes: Option<Vec<u8>> = match &data {
                Some((kind, b)) if kind.contains("svg") => Some(b.clone()),
                Some(_) => return None,
                None if crate::browse::sid_of(&self.dirs).is_some() => {
                    // a web page's picture as the window fetched it: an SVG by what it holds
                    let b = crate::browse::image(&self.dirs, t)?;
                    if !looks_svg(&b) {
                        return None;
                    }
                    Some(b.to_vec())
                }
                None if named_svg => self.path(t).and_then(|p| {
                    let meta = std::fs::metadata(&p).ok()?;
                    if meta.len() > 2 * 1024 * 1024 {
                        return None;
                    }
                    std::fs::read(&p).ok()
                }),
                None => return None,
            };
            let el = bytes.filter(|b| b.len() <= 2 * 1024 * 1024).and_then(|b| {
                let doc = crate::html::parse(&String::from_utf8_lossy(&b));
                first_svg_el(&doc.root).cloned()
            });
            self.svgs.insert(src.to_string(), el);
        }
        self.svgs.get(src).and_then(|e| e.as_ref())
    }

    pub fn size(&mut self, src: &str) -> Option<(usize, usize)> {
        if let Some(e) = self.svg_of(src) {
            let (w, h) = crate::svg::Svg::new(e).natural();
            return Some((w.round().max(1.0) as usize, h.round().max(1.0) as usize));
        }
        if !self.imgs.contains_key(src) && src.trim_start().starts_with("data:") {
            // a picture written into the page (data:image/png;base64,...)
            let img = data_address(src.trim()).filter(|(_, b)| b.len() <= 8 * 1024 * 1024).and_then(|(_, b)| crate::images::decode_any(&b));
            self.imgs.insert(src.to_string(), img);
        }
        if !self.imgs.contains_key(src) && crate::browse::sid_of(&self.dirs).is_some() {
            // a web page in the web window: its images as the window fetched them, within budget
            // (one not fetched yet is not noted: a later pass looks again)
            match crate::browse::image(&self.dirs, src) {
                Some(b) => {
                    let img = if self.web_bytes < WEB_IMAGE_BUDGET { crate::images::decode_any(&b) } else { None };
                    if let Some((_, _, px)) = &img {
                        self.web_bytes += px.len();
                    }
                    self.imgs.insert(src.to_string(), img);
                }
                None => return None,
            }
        }
        if !self.imgs.contains_key(src) {
            let img = match self.path(src) {
                Some(p) => std::fs::metadata(&p).ok().filter(|m| m.len() <= 8 * 1024 * 1024).and_then(|_| std::fs::read(&p).ok()).and_then(|b| crate::images::decode_any(&b)),
                // no file of the app's: one it makes (a cover, a game's icon). The client asks the
                // app for it; there a moment later, and the page laid out again with it
                None => {
                    let at = ImageStore::local(src);
                    match if crate::http::safe_path(&at) { crate::images::picture(&at) } else { Some(None) } {
                        Some(img) => img,
                        None => return None,
                    }
                }
            };
            self.imgs.insert(src.to_string(), img);
        }
        self.imgs.get(src).and_then(|i| i.as_ref().map(|(w, h, _)| (*w, *h)))
    }

    /// The picture's shape in one colour (a mask): an SVG's shapes all inked so; another
    /// picture by how solid each of its pixels is.
    pub fn draw_ink(&mut self, cv: &mut Canvas, src: &str, x: i32, y: i32, dw: i32, dh: i32, ink: u32) {
        if dw <= 0 || dh <= 0 {
            return;
        }
        let rgb = (((ink >> 16) & 255) as u8, ((ink >> 8) & 255) as u8, (ink & 255) as u8);
        if let Some(e) = self.svg_of(src) {
            let mut sv = crate::svg::Svg::new(e);
            sv.ink = true;
            sv.z = sc();
            sv.draw(cv, x, y, dw, dh, rgb);
            return;
        }
        let key = (src.to_string(), dw, dh);
        if !self.scaled.contains_key(&key) {
            let scaled = match self.imgs.get(src) {
                Some(Some((w, h, rgba))) => crate::emoji::box_scale(rgba, *w, *h, dw as usize, dh as usize),
                _ => return,
            };
            self.scaled.insert(key.clone(), scaled);
        }
        if let Some(px_) = self.scaled.get(&key) {
            for row in 0..dh {
                for col in 0..dw {
                    let a = px_[((row * dw + col) * 4 + 3) as usize] as u32;
                    if a != 0 {
                        // the colour, as solid as the picture is there (its ink already weighed)
                        cv.blend_pm(x + col, y + row, rgb.0 as u32 * a / 255, rgb.1 as u32 * a / 255, rgb.2 as u32 * a / 255, a);
                    }
                }
            }
        }
    }

    pub fn draw(&mut self, cv: &mut Canvas, src: &str, x: i32, y: i32, dw: i32, dh: i32) {
        if dw <= 0 || dh <= 0 {
            return;
        }
        if let Some(e) = self.svg_of(src) {
            // an SVG picture: its shapes drawn at the size it is shown at
            let mut sv = crate::svg::Svg::new(e);
            sv.z = sc();
            sv.draw(cv, x, y, dw, dh, (0, 0, 0));
            return;
        }
        let key = (src.to_string(), dw, dh);
        if !self.scaled.contains_key(&key) {
            let scaled = match self.imgs.get(src) {
                Some(Some((w, h, rgba))) => crate::emoji::box_scale(rgba, *w, *h, dw as usize, dh as usize),
                _ => return,
            };
            self.scaled.insert(key.clone(), scaled);
        }
        if let Some(px_) = self.scaled.get(&key) {
            for row in 0..dh {
                for col in 0..dw {
                    let i = ((row * dw + col) * 4) as usize;
                    if px_[i + 3] != 0 {
                        cv.blend_pm(x + col, y + row, px_[i] as u32, px_[i + 1] as u32, px_[i + 2] as u32, px_[i + 3] as u32);
                    }
                }
            }
        }
    }
}

/// A data: address's media type and bytes (base64, or percent-encoded text).
pub fn data_address(src: &str) -> Option<(String, Vec<u8>)> {
    let rest = src.strip_prefix("data:").or_else(|| src.strip_prefix("DATA:"))?;
    let (head, body) = rest.split_once(',')?;
    let head = head.to_ascii_lowercase();
    let kind = head.split(';').next().unwrap_or("").trim().to_string();
    if head.split(';').any(|p| p.trim() == "base64") {
        return crate::der::base64(body).map(|b| (kind, b));
    }
    // percent-encoded (or plain) text
    let b = body.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    Some((kind, out))
}

/// The bytes are an SVG document (by what they hold, after any XML preamble).
fn looks_svg(b: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&b[..b.len().min(1024)]).to_ascii_lowercase();
    head.contains("<svg")
}

/// The first <svg> element in a parsed document.
fn first_svg_el(el: &El) -> Option<&El> {
    if el.tag == "svg" {
        return Some(el);
    }
    for k in &el.kids {
        if let Node::El(e) = k {
            if let Some(f) = first_svg_el(e) {
                return Some(f);
            }
        }
    }
    None
}

/// One cell of a table's grid: its box, the row and column it starts at, its spans.
struct TCell<'a> {
    b: &'a LBox,
    row: usize,
    col: usize,
    cs: usize,
    rs: usize,
}

/// A table's rows in drawing order (header groups first, footer groups last), each with the
/// group it sits in; its captions (above, below); its cells on the grid.
struct TGrid<'a> {
    rows: Vec<(Option<&'a LBox>, Option<&'a LBox>)>,
    cells: Vec<TCell<'a>>,
    ncols: usize,
    caps: Vec<&'a LBox>,
}

fn disp_of(b: &LBox) -> &str {
    b.st.display.as_deref().unwrap_or("")
}

/// Whether an empty block's top and bottom margins meet (it is a plain block that is not a
/// box of its own for what is inside it, and holds nothing in the flow but white space).
fn collapses_through(b: &LBox) -> bool {
    matches!(disp_of(b), "" | "block" | "list-item") && b.st.ovx.is_none() && b.st.ovy.is_none() && b.tag.is_some() && !b.tag_in(&["input", "select", "textarea", "img", "svg", "canvas", "video", "audio", "iframe", "hr"]) && b.kids.iter().all(|k| out_of_flow(k) || k.text.as_deref().map(|t| t.trim().is_empty()).unwrap_or(false))
}

fn span_attr(b: &LBox, k: &str) -> usize {
    b.attr(k).and_then(|v| v.trim().parse::<i64>().ok()).map(|n| n.max(0) as usize).unwrap_or(1)
}

/// A table's grid: rows from its row groups and rows (a run of cells, or of anything else,
/// straight in the table or a group makes a row of its own), cells placed in the first free
/// slot of their row with their colspan and rowspan (a rowspan of 0 runs to the last row).
fn table_grid(b: &LBox) -> TGrid<'_> {
    let mut head: Vec<(Option<&LBox>, Option<&LBox>, Vec<&LBox>)> = Vec::new();
    let mut body: Vec<(Option<&LBox>, Option<&LBox>, Vec<&LBox>)> = Vec::new();
    let mut foot: Vec<(Option<&LBox>, Option<&LBox>, Vec<&LBox>)> = Vec::new();
    let mut caps: Vec<&LBox> = Vec::new();
    fn cells_of(r: &LBox) -> Vec<&LBox> {
        r.kids.iter().filter(|k| k.text.is_none() && !out_of_flow(k) && !disp_of(k).starts_with("table-column")).collect()
    }
    fn rows_of<'a>(g: Option<&'a LBox>, kids: &'a [LBox], out: &mut Vec<(Option<&'a LBox>, Option<&'a LBox>, Vec<&'a LBox>)>) {
        let mut loose: Vec<&LBox> = Vec::new();
        for k in kids.iter() {
            if k.text.is_some() || out_of_flow(k) || disp_of(k).starts_with("table-column") {
                continue;
            }
            if disp_of(k) == "table-row" {
                if !loose.is_empty() {
                    out.push((None, g, std::mem::take(&mut loose)));
                }
                out.push((Some(k), g, cells_of(k)));
            } else {
                loose.push(k);
            }
        }
        if !loose.is_empty() {
            out.push((None, g, loose));
        }
    }
    let mut loose: Vec<&LBox> = Vec::new();
    for k in b.kids.iter() {
        if k.text.is_some() || out_of_flow(k) {
            continue;
        }
        let d = disp_of(k);
        if d == "table-caption" {
            caps.push(k);
            continue;
        }
        if d.starts_with("table-column") {
            continue;
        }
        let grouped = d == "table-header-group" || d == "table-footer-group" || d == "table-row-group" || d == "table-row";
        if grouped && !loose.is_empty() {
            body.push((None, None, std::mem::take(&mut loose)));
        }
        match d {
            "table-header-group" => rows_of(Some(k), &k.kids, &mut head),
            "table-footer-group" => rows_of(Some(k), &k.kids, &mut foot),
            "table-row-group" => rows_of(Some(k), &k.kids, &mut body),
            "table-row" => body.push((Some(k), None, cells_of(k))),
            _ => loose.push(k),
        }
    }
    if !loose.is_empty() {
        body.push((None, None, loose));
    }
    let all: Vec<(Option<&LBox>, Option<&LBox>, Vec<&LBox>)> = head.into_iter().chain(body).chain(foot).collect();
    let n = all.len();
    let mut taken: Vec<Vec<bool>> = vec![Vec::new(); n];
    let mut cells: Vec<TCell> = Vec::new();
    let mut ncols = 0usize;
    for (ri, (_, _, cs)) in all.iter().enumerate() {
        let mut col = 0usize;
        for c in cs.iter() {
            while taken[ri].get(col).copied().unwrap_or(false) {
                col += 1;
            }
            let span = span_attr(c, "colspan").max(1).min(1000);
            let rs0 = span_attr(c, "rowspan");
            let rs = if rs0 == 0 { n - ri } else { rs0.min(n - ri).max(1) };
            for r in ri..ri + rs {
                while taken[r].len() < col + span {
                    taken[r].push(false);
                }
                for q in col..col + span {
                    taken[r][q] = true;
                }
            }
            cells.push(TCell { b: c, row: ri, col, cs: span, rs });
            col += span;
            ncols = ncols.max(col);
        }
    }
    TGrid { rows: all.into_iter().map(|(r, g, _)| (r, g)).collect(), cells, ncols, caps }
}

/// total shared out in whole panel px by weight (all alike when every weight is 0), the parts
/// adding up to the total exactly.
fn share(total: i32, weights: &[i32]) -> Vec<i32> {
    let n = weights.len();
    if n == 0 {
        return Vec::new();
    }
    let ws: Vec<i64> = if weights.iter().all(|&w| w <= 0) { vec![1; n] } else { weights.iter().map(|&w| w.max(0) as i64).collect() };
    let sum: i64 = ws.iter().sum();
    let mut out = Vec::with_capacity(n);
    let (mut acc, mut prev) = (0i64, 0i64);
    for w in ws {
        acc += w;
        let cur = total as i64 * acc / sum;
        out.push((cur - prev) as i32);
        prev = cur;
    }
    out
}

/// A border width in panel px as a browser snaps it: whole device pixels, rounded down (a
/// hairline still one pixel).
fn bw_px(v: f64) -> i32 {
    let x = v * sc();
    if x <= 0.0 {
        0
    } else if x < 1.0 {
        1
    } else {
        x.floor() as i32
    }
}

/// A cell's border widths in panel px: top, right, bottom, left.
fn cell_borders(b: &LBox) -> [i32; 4] {
    let bw = b.st.border4;
    [bw_px(bw[0]), bw_px(bw[1]), bw_px(bw[2]), bw_px(bw[3])]
}

/// A 3D rendering context being drawn (a box with transform-style: preserve-3d whose parent is
/// flat): each box of it, its own and each turned box under it through preserve-3d boxes, is
/// drawn on a layer of its own and laid onto the screen through its whole matrix (its parents'
/// turns, and the perspective they stand in together), the nearest the eye in front at each
/// pixel. A browser sorts such planes and splits those that cut through each other; a depth kept
/// at each pixel comes to the same, and shows each where it is nearer where they cut.
struct Ctx3d {
    /// the screen (or the flat layer) the context is drawn onto
    page: Vec<u32>,
    /// how near the eye what is drawn at each pixel is (larger: nearer; nothing yet: -inf)
    depth: Vec<f32>,
    /// the layer of the preserve-3d box whose children are being drawn, to the screen (with its
    /// perspective and the page's scroll)
    g: crate::xform::M4,
    /// the page's scroll when the context began: what its layers leave lands on the page with it
    scroll0: i32,
    /// what the context may draw (its clip when it began)
    clip: (i32, i32, i32, i32),
    /// a layer's first (dark) drawing: its turned children wait for the second
    quiet: bool,
    /// what the context's layers left to be tapped, and their boxes, already where they land
    /// (index ranges of hits, h3, geom rects, cx hits and boxes): the layers round them leave
    /// those alone
    done: Vec<[(usize, usize); 5]>,
}

pub struct Layout {
    pub hits: Vec<(i32, i32, i32, i32, String, String)>,
    /// every box with an action (data-h3) the drawing pass placed: x, y, w, h, data-h3, label
    pub h3: Vec<(i32, i32, i32, i32, String, String)>,
    pub images: ImageStore,
    /// the right edge of the widest box drawn so far (how far a sideways scroller's content reaches)
    max_right: i32,
    /// an out-of-flow box (by its number) -> where it would have sat in the flow
    static_pos: HashMap<usize, (i32, i32)>,
    /// an out-of-flow box's exact height, handed to its block(): set when its top and bottom
    /// (or a percentage height) fix it
    fix_h: Option<i32>,
    /// a one-line flex row's box height, handed to its flex() for the pass that draws
    cross_hint: Option<i32>,
    /// handed to the next block(): a flex row item's outer width; what a percentage height is of
    flex_w: Option<i32>,
    pct_h: Option<i32>,
    /// handed to the next content(): its box's own inner height when that is known
    kid_h: Option<i32>,
    /// where each element with a number lands, for the page's scripts: 0 not noted (a measuring
    /// pass, the second pass of what is pinned), 1 on the page, 2 pinned to the screen
    geom_mode: u8,
    /// canvases met while the page is drawn: 0 not noted; 1 the page's own pass (each one's box
    /// is noted and what is under it kept); 2 and 3 the passes after it, which start each
    /// canvas's box black and white (what the page draws over a canvas is then told apart
    /// from what is under it)
    cv_mode: u8,
    cv_at: usize,
    cvs: Vec<CvLayer>,
    geom: Geom,
    /// how deep inside out-of-flow boxes the layout is (0 = the page's own flow)
    oof: i32,
    /// how deep inside boxes of a set height that clip what runs past them (overflow) the layout
    /// is: what is inside one never grows past it (the page could not show it)
    in_clip: i32,
    /// exact places down the page (64ths of a px), as a browser keeps them: handed to the next
    /// block() or content(), how far past the y it is given its exact top is (what rounding it to
    /// the pixel left over, -32..32); from the last block(), its exact outer height and its top
    /// and bottom margins; from the last content(), its exact height and its last block child's
    /// bottom margin; from the last flex() or grid(), its exact height
    yf: i64,
    ex: (i64, i64, i64),
    cex: (i64, i64),
    fex: Option<i64>,
    /// from the last flex row: where its first item that a scroller settles on sits along it,
    /// that item's width and edge (scroll-snap-align), and how far the row's items reach
    row_ext: Option<(i32, i32, u8, i32)>,
    /// the screen's height (panel px): what "a screen-sized box" is weighed against
    pub view_h: i32,
    /// html's and body's backgrounds are drawn apart (fixed to the screen, render_page's
    /// backdrop): not with the page
    root_back: bool,
    /// the boxes being drawn, outermost first (selector, how it lays out its content, its
    /// width): named in the log when text ends up squeezed into a strip
    chain: Vec<String>,
    /// for this layout: a table's columns by (table, width) and a cell's measured height by
    /// (cell, width), worked out once however many passes ask (a long table stays quick)
    tcols: HashMap<(usize, i32), (Vec<i32>, Vec<i32>, Vec<bool>, Vec<(f64, i32)>)>,
    cellh: HashMap<(usize, i32), i32>,
    /// handed to the next block(): it is a block in a block's flow (its margins can meet its
    /// children's); handed to the next content(): its first child's top margin is the box's own
    /// (met); from the last content(): the bottom margin of its last block child
    flow_kid: bool,
    absorb: bool,
    last_mb: i32,
    /// handed to the next block(): a list item's number in its list
    li_num: i64,
    /// a row setting its boxes on one baseline is measuring a box: the first line laid out
    /// in it says where its baseline is (px down the page) in `base`
    base_on: bool,
    /// how deep in the measuring of a box by its content: a percentage of that width is no size
    inside: i32,
    /// the boxes of a line measured at their least (min-content), not at their widest
    least: bool,
    /// what boxes measured by their content came to in this pass: (a box's own number, the width
    /// around it, how it was asked): boxes in boxes each ask for theirs again, and without this
    /// the work doubles with every level
    sized: HashMap<(usize, i32, u8), i32>,
    base: Option<i32>,
    /// an inline block is being measured: each line laid out in it says where its baseline is
    /// (the last one stays, in `last`)
    last_on: bool,
    last: Option<i32>,
    /// `base` and `last` exactly (64ths of a px down the page) when a line of text set them: an
    /// inline block's line takes its baseline from them (atom_metrics), where they still agree
    base64: Option<i64>,
    last64: Option<i64>,
    /// handed to the next block(): it is the pass that draws a faded box (not faded again)
    fade_off: bool,
    /// the box's drop shadow is being drawn: the box itself is drawn as it is (block_in)
    ds_off: bool,
    /// handed to the next block(): it is the pass that draws a transformed box flat on its
    /// layer (not transformed again)
    tf_off: bool,
    /// the border box the last block() laid out (x, y, width, height; page px)
    bbox: (i32, i32, i32, i32),
    /// the eye a box with perspective gives its children: where it is (page px) and how far
    persp: Option<(f64, f64, f64)>,
    /// handed to a select being drawn: the inner edge of its right border and its middle
    /// down (screen px), where a browser sets its arrow
    sel_box: Option<(i32, i32)>,
    /// the 3D rendering context being drawn, if any (see Ctx3d)
    c3: Option<Box<Ctx3d>>,
    /// while a box draws what is in it: it is a preserve-3d box of the 3D context being drawn,
    /// so its children are planes of that context (block() keeps it for each box's children and
    /// gives its siblings back theirs); p3d_up: the same, handed to block_in for the box itself
    p3d_in: bool,
    p3d_up: bool,
}

impl Drop for Layout {
    fn drop(&mut self) {
        // a web page's pictures, decoded, kept for its next pass
        if crate::browse::sid_of(&self.images.dirs).is_some() {
            web_pictures_keep(std::mem::replace(&mut self.images, ImageStore::new(&[])));
        }
    }
}

impl Layout {
    pub fn new(dirs: &[(String, String)]) -> Layout {
        let images = web_pictures_take(dirs).unwrap_or_else(|| ImageStore::new(dirs));
        Layout { hits: Vec::new(), h3: Vec::new(), images, max_right: 0, static_pos: HashMap::new(), fix_h: None, cross_hint: None, flex_w: None, pct_h: None, kid_h: None, geom_mode: 0, cv_mode: 0, cv_at: 0, cvs: Vec::new(), geom: Geom::default(), oof: 0, in_clip: 0, yf: 0, ex: (0, 0, 0), cex: (0, 0), fex: None, row_ext: None, view_h: scr_h(), root_back: false, chain: Vec::new(), tcols: HashMap::new(), cellh: HashMap::new(), flow_kid: false, absorb: false, last_mb: 0, li_num: 0, base_on: false, inside: 0, least: false, sized: HashMap::new(), base: None, last_on: false, last: None, base64: None, last64: None, fade_off: false, ds_off: false, tf_off: false, bbox: (0, 0, 0, 0), persp: None, sel_box: None, c3: None, p3d_in: false, p3d_up: false }
    }

    /// Lay out an out-of-flow box against its containing block (x, y, width, height): its width
    /// from left and right or shrunk to its content, set by the sides it gives (else where it
    /// would have sat), stretched between top and bottom, moved by its translate.
    fn place_abs(&mut self, cx: &mut Ctx, a: &LBox, cbx: i32, cby: i32, cbw: i32, cbh: i32, under: Rgba) {
        let st = &a.st;
        let left = st.pos_left.map(|v| px(v, cbw));
        let right = st.pos_right.map(|v| px(v, cbw));
        let top = st.pos_top.map(|v| px(v, cbh));
        let bottom = st.pos_bottom.map(|v| px(v, cbh));
        let (inner, outer) = edges_of(a, cbw);
        let sized = match st.width {
            Some(w) => w != BoxLen::Auto,
            None => false,
        };
        // held by both sides with auto margins: centred (how a browser centres a dialog): as wide
        // as its content across, as tall as its content down
        let m4 = margins_of(a);
        let center_x = left.is_some() && right.is_some() && m4[1] == BoxLen::Auto && m4[3] == BoxLen::Auto && !sized;
        let center_y = top.is_some() && bottom.is_some() && m4[0] == BoxLen::Auto && m4[2] == BoxLen::Auto && st.height.is_none();
        let (avail, aw) = if sized {
            let w0 = px(st.width.unwrap_or(BoxLen::Auto), cbw);
            // its width held between its least and most (a 34px arrow button with a 44px least
            // width is 44px wide, so set against the right side it starts 10px further left)
            let mut bw = if st.border_box { w0 } else { w0 + inner };
            if let Some(mx) = st.max_width.filter(|m| *m != BoxLen::Auto) {
                let m = px(mx, cbw);
                bw = bw.min(if st.border_box { m } else { m + inner });
            }
            if let Some(mn) = st.min_width.filter(|m| *m != BoxLen::Auto) {
                let m = px(mn, cbw);
                bw = bw.max(if st.border_box { m } else { m + inner });
            }
            (cbw, bw + outer)
        } else if left.is_some() && right.is_some() {
            let mut v = (cbw - left.unwrap_or(0) - right.unwrap_or(0)).max(0);
            if center_x {
                v = self.fit_in(a, v, cbw);
                if let Some(mx) = st.max_width {
                    let mw = px(mx, cbw);
                    v = v.min((if st.border_box { mw } else { mw + inner }) + outer).max(0);
                }
            }
            (v, v)
        } else {
            // shrunk to fit: as wide as its content at its widest, within the room it has, but
            // never narrower than its content can go (a line that may not wrap, its longest word)
            let room = cbw - left.unwrap_or(0) - right.unwrap_or(0);
            let v = self.fit_in(a, room, cbw);
            (v, v)
        };
        let (sx, sy) = self.static_pos.get(&uid(a)).copied().unwrap_or((cbx, cby));
        let mut ax = match (left, right) {
            (Some(l), _) => cbx + l,
            (None, Some(r)) => cbx + cbw - r - aw,
            _ => sx,
        };
        if center_x {
            ax = cbx + left.unwrap_or(0) + (cbw - left.unwrap_or(0) - right.unwrap_or(0) - aw).max(0) / 2;
        }
        let mut fix: Option<i32> = None;
        let mh = if top.is_some() && bottom.is_some() && st.height.is_none() && !center_y {
            let mut v = (cbh - top.unwrap_or(0) - bottom.unwrap_or(0) - vmargins(a, avail)).max(0);
            // held between its top and bottom, but never under its own least height nor over
            // its most (a 32px strip's arrow button with a 44px least height is 44px tall)
            let vedges = px(st.padding4[0], avail) + px(st.padding4[2], avail) + bw_px(st.border4[0]) + bw_px(st.border4[2]);
            if let Some(BoxLen::Px(mx)) = st.max_height {
                v = v.min(round(mx * sc()) + if st.border_box { 0 } else { vedges });
            }
            if let Some(BoxLen::Px(mn)) = st.min_height {
                v = v.max(round(mn * sc()) + if st.border_box { 0 } else { vedges });
            }
            fix = Some(v);
            v
        } else if let Some(hv) = st.height.filter(|h| h.relative()) {
            // a height with a percentage in it is of the containing block's height
            let v = px(hv, cbh).max(0);
            fix = Some(v);
            v
        } else {
            0
        };
        let draw0 = cx.draw;
        cx.draw = false;
        self.oof += 1;
        self.fix_h = fix;
        // out of the flow: nothing in it is on its container's first line
        let watch = std::mem::replace(&mut self.base_on, false);
        let ah = self.block(cx, a, 0, 0, avail, under, mh).0;
        cx.draw = draw0;
        let mut ay = match (top, bottom) {
            (Some(t), _) => cby + t,
            (None, Some(bm)) => cby + cbh - bm - ah,
            _ => sy,
        };
        if center_y {
            ay = cby + top.unwrap_or(0) + (cbh - top.unwrap_or(0) - bottom.unwrap_or(0) - ah).max(0) / 2;
        }
        if let Some(t) = st.tx {
            ax += px(t, aw);
        }
        if let Some(t) = st.ty {
            ay += px(t, ah);
        }
        self.fix_h = fix;
        self.block(cx, a, ax, ay, avail, under, mh);
        self.base_on = watch;
        self.fix_h = None;
        self.oof -= 1;
    }

    /// A length of a box's own while a width is asked for: none when it is auto, or a percentage (a
    /// calc() with one) of a width that is itself being worked out from what is in it, no size
    /// there, as in a browser (CSS Sizing 5.2.1: a bar whose fill is 60% wide does not widen it).
    fn size_of(&self, l: Option<BoxLen>) -> Option<BoxLen> {
        l.filter(|l| *l != BoxLen::Auto && !(self.inside > 0 && l.relative()))
    }

    /// An outer width (64ths of a panel px) held to a box's max-width, then its min-width (which
    /// wins).
    fn hold64(&self, b: &LBox, v: i64, cbw: i32) -> i64 {
        self.hold_most64(b, v, cbw).max(self.least_said64(b, cbw).unwrap_or(i64::MIN))
    }

    fn hold_most64(&self, b: &LBox, v: i64, cbw: i32) -> i64 {
        match self.size_of(b.st.max_width) {
            Some(m) if b.text.is_none() => v.min(self.outer64(b, m, cbw)),
            _ => v,
        }
    }

    /// A box's min-width as an outer width (64ths of a panel px), when it says one.
    fn least_said64(&self, b: &LBox, cbw: i32) -> Option<i64> {
        self.size_of(b.st.min_width).filter(|_| b.text.is_none()).map(|m| self.outer64(b, m, cbw))
    }

    /// The outer width (64ths of a panel px) of a box whose width is `l`, by its box-sizing.
    fn outer64(&self, b: &LBox, l: BoxLen, cbw: i32) -> i64 {
        let (inner, outer) = edges64_of(b, cbw);
        let v = px64(l, cbw);
        (if b.st.border_box { v.max(inner) } else { v.max(0) + inner }) + outer
    }

    /// hold64 in whole px.
    fn hold(&self, b: &LBox, v: i32, cbw: i32) -> i32 {
        if b.text.is_some() || (b.st.max_width.is_none() && b.st.min_width.is_none()) {
            return v;
        }
        let (inner, outer) = edges_of(b, cbw);
        let of = |l: BoxLen| {
            let x = px(l, cbw);
            (if b.st.border_box { x.max(inner) } else { x.max(0) + inner }) + outer
        };
        let v = self.size_of(b.st.max_width).map(|m| v.min(of(m))).unwrap_or(v);
        self.size_of(b.st.min_width).map(|m| v.max(of(m))).unwrap_or(v)
    }

    /// The least a grid's column can be for an item (outer panel px): its min-width when given;
    /// nothing for a box that clips or scrolls sideways; else its min-content width.
    fn track_floor(&mut self, it: &LBox, cbw: i32) -> i32 {
        if let Some(v) = self.least_said64(it, cbw) {
            return r64(v);
        }
        if it.st.ovx.is_some() {
            return 0;
        }
        self.min_content(it, cbw)
    }

    /// What a flex item may not shrink below (outer, 64ths of a panel px): its min-width when
    /// given; its padding and borders for a box that clips or scrolls sideways; else what is in it
    /// at its least, or its own width when that is less (a row of boxes each 300 px wide shrinks
    /// them to the row), never more than its max-width (CSS Flexbox 4.5). Exact for a box of
    /// words, so a row of such items shrunk to their words lies where a browser's does (the top
    /// bar's LOCAL, CLOUD, RAM, each half a px wider when rounded up, moved the last one 4 px).
    fn flex_floor64(&mut self, it: &LBox, cbw: i32) -> i64 {
        if let Some(v) = self.least_said64(it, cbw) {
            return v;
        }
        let (inner, outer) = edges64_of(it, cbw);
        if it.st.ovx.is_some() {
            return inner + outer;
        }
        let got = match self.words_least64(it, cbw) {
            Some(v) => v,
            None => self.min_content_of(it, cbw, false, true) as i64 * 64,
        };
        let got = match self.size_of(it.st.width) {
            Some(w) => got.min(self.outer64(it, w, cbw)),
            None => got,
        };
        self.hold_most64(it, got, cbw)
    }

    /// A flex item's part in how wide its row wants to be, by its flex-basis when it says one: one
    /// that does not grow is never wider than it, one that does not shrink never narrower (CSS
    /// Flexbox 9.9.1). A basis that is a percentage is none here (`flex: 1` and `flex: 0 1` are 0%).
    fn by_basis64(&mut self, it: &LBox, v: i64, cbw: i32) -> i64 {
        let Some(bs) = self.size_of(it.st.basis) else { return v };
        let base = self.outer64(it, bs, cbw);
        let v = if it.st.shrink.unwrap_or(1.0) <= 0.0 { v.max(base) } else { v };
        if it.st.grow.unwrap_or(0.0) <= 0.0 && v > base {
            // (never under what it may not shrink below)
            return base.max(self.flex_floor64(it, cbw));
        }
        v
    }

    /// A flex item's share of the least its row can be (outer, 64ths of a panel px): its width when
    /// it is a length, else what is in it at its least, held between its min-width and max-width.
    fn item_least64(&mut self, it: &LBox, cbw: i32, row: bool) -> i64 {
        let got = match it.st.width.filter(|w| *w != BoxLen::Auto && !w.relative()) {
            Some(w) => self.outer64(it, w, cbw),
            None if it.st.fit == 2 => self.intrinsic64(it, cbw).0,
            None => match self.words_least64(it, cbw) {
                Some(v) => v,
                None => self.min_content_of(it, cbw, true, true) as i64 * 64,
            },
        };
        let got = if row { self.by_basis64(it, got, cbw) } else { got };
        self.hold64(it, got, cbw)
    }

    /// The least width of what is in a flex item that is a box of words (and boxes among them),
    /// exactly (outer, 64ths of a panel px): its longest word (its one line when it may not wrap)
    /// and its padding and borders as a browser keeps them; none for any other box.
    fn words_least64(&mut self, it: &LBox, cbw: i32) -> Option<i64> {
        let st = &it.st;
        let disp = st.display.as_deref().unwrap_or("");
        let plain = it.text.is_none()
            && it.svg.is_none()
            && !it.tag_in(&["input", "select", "textarea", "img", "canvas", "svg", "video", "audio", "iframe", "table"])
            && !disp.ends_with("flex")
            && !disp.ends_with("grid")
            && !disp.starts_with("table")
            && it.kids.iter().any(|k| !out_of_flow(k))
            && it.kids.iter().all(|k| k.inline || k.text.is_some() || out_of_flow(k));
        if !plain {
            return None;
        }
        let pending: Vec<&LBox> = it.kids.iter().filter(|k| !out_of_flow(k)).collect();
        let (inner, outer) = edges64_of(it, cbw);
        Some(self.line_least64(it, &pending, cbw) + inner + outer)
    }

    /// The least width of a line's words and boxes (64ths of a panel px): the widest word or box,
    /// each box at its own least; its one line when it may not wrap.
    fn line_least64(&mut self, b: &LBox, pending: &[&LBox], cbw: i32) -> i64 {
        self.inside += 1;
        let was = std::mem::replace(&mut self.least, !b.st.nowrap);
        let (runs, _) = self.flow_runs(b, &inline_pieces(pending), cbw);
        self.least = was;
        self.inside -= 1;
        if b.st.nowrap { run_width64(&runs) } else { run_min_width64(&runs) }
    }

    /// A box's min-content outer width (panel px): its longest word or widest unbreakable
    /// piece; a sized box its width (a percentage is not a size here); a control its own width
    /// unless it is fluid; a row that cannot wrap the sum of its items' floors.
    fn min_content(&mut self, b: &LBox, cbw: i32) -> i32 {
        let v = self.min_content_of(b, cbw, true, false);
        if b.inline && !b.atomic { v } else { self.hold(b, v, cbw) }
    }

    /// min_content, by its content alone when own is false (a table cell's width is the
    /// column's to settle, its content the least it can take); `item`: the box is a flex
    /// item, a block whatever its own display says (CSS blockifies flex items)
    fn min_content_of(&mut self, b: &LBox, cbw: i32, own: bool, item: bool) -> i32 {
        self.kept(b, cbw, own, item, true)
    }

    /// intrinsic0_of and min_content_of (`least`), worked out once for each box in a pass.
    fn kept(&mut self, b: &LBox, cbw: i32, own: bool, item: bool, least: bool) -> i32 {
        let key = (b.id, cbw, own as u8 | (item as u8) << 1 | (b.inline as u8) << 2 | ((self.inside > 0) as u8) << 3 | (least as u8) << 4);
        if b.id != 0 {
            if let Some(v) = self.sized.get(&key) {
                return *v;
            }
        }
        let v = if least { self.min_content_new(b, cbw, own, item) } else { self.intrinsic0_new(b, cbw, own, item) };
        if b.id != 0 {
            self.sized.insert(key, v);
        }
        v
    }

    fn min_content_new(&mut self, b: &LBox, cbw: i32, own: bool, item: bool) -> i32 {
        if b.text.is_some() || (b.inline && !b.atomic && !item) {
            let mut runs = Vec::new();
            // placed out of the flow, an inline element is a box of its own: its words and its
            // edges (an absolutely placed "N" on a compass is a letter wide, so centring it by
            // half its width sets it over the middle)
            let apart = out_of_flow(b) && b.text.is_none();
            if apart {
                for k in &b.kids {
                    runs_of(k, &mut runs);
                }
            } else {
                runs_of(b, &mut runs);
            }
            // an inline element with a box of its own: its runs carry its edges already
            let (inner, outer) = if b.text.is_none() && (apart || Deco::of(b).is_none()) { edges_of(b, cbw) } else { (0, 0) };
            if b.st.nowrap {
                return run_width(&normalise(runs)) + inner + outer;
            }
            return run_min_width(&normalise(runs)) + inner + outer;
        }
        let st = &b.st;
        let (inner, outer) = edges_of(b, cbw);
        if let (Some(w), true) = (st.width, own) {
            if w != BoxLen::Auto && !w.relative() {
                let w = px(w, cbw);
                return (if st.border_box { w } else { w + inner }) + outer;
            }
        }
        if own && st.fit == 2 {
            return self.intrinsic0_of(b, cbw, false, item);
        }
        if disp_of(b) == "table" {
            return self.table_minmax(b, cbw).0 + inner + outer;
        }
        if b.tag_in(&["input", "select", "textarea", "img", "canvas", "audio"]) {
            let fluid = st.width.map(|w| w.relative()).unwrap_or(false) || st.max_width.map(|w| w.relative()).unwrap_or(false);
            return (if fluid { 0 } else { self.control_w(b, cbw) }) + inner + outer;
        }
        if b.tag_is("svg") {
            return inner + outer;
        }
        let flex_box = st.display.as_deref().map(|d| d.ends_with("flex")).unwrap_or(false);
        let row_flex = flex_box && !st.flex_direction.starts_with("column");
        let wraps = st.flex_wrap.starts_with("wrap");
        if flex_box {
            // a flex box's least width is its items': each element child an item of its own,
            // inline or not (a segmented control's buttons, a header's figures), loose text
            // together, the white space between items nothing: the items flex() lays out.
            // A row that cannot wrap: the sum of what each is at its least, and its gaps; one that
            // wraps, or a column: the widest item's least width. Exact (64ths of a px, a box of
            // words its words' own width), rounded up once, as flex() lays the row out.
            let mut widths: Vec<i64> = Vec::new();
            for g in flex_groups(b) {
                if let (1, None) = (g.len(), g[0].text.as_ref()) {
                    let kb = g[0];
                    self.inside += 1;
                    widths.push(self.item_least64(kb, cbw, row_flex && !wraps));
                    self.inside -= 1;
                } else {
                    let mut runs = Vec::new();
                    for t in g.iter() {
                        runs_of(t, &mut runs);
                    }
                    let runs = normalise(runs);
                    widths.push(if st.nowrap { run_width64(&runs) } else { run_min_width64(&runs) });
                }
            }
            let content = if row_flex && !wraps {
                let gap64 = (st.gap.unwrap_or(0.0) * sc() * 64.0) as i64;
                crate::text::ceil64(widths.iter().sum::<i64>() + gap64 * (widths.len() as i64 - 1).max(0))
            } else {
                crate::text::ceil64(widths.iter().copied().max().unwrap_or(0))
            };
            return content + inner + outer;
        }
        // a grid whose columns are all lengths: those and the gaps between them
        if st.display.as_deref().map(|d| d.ends_with("grid")).unwrap_or(false) {
            if let Some(ws) = st.grid.as_deref().and_then(grid_fixed_cols) {
                let gap_c = round(st.gap.unwrap_or(0.0) * sc());
                return ws.iter().sum::<i32>() + gap_c * (ws.len() as i32 - 1).max(0) + inner + outer;
            }
        }
        let mut widths: Vec<i32> = Vec::new();
        let mut pending: Vec<&LBox> = Vec::new();
        let n = b.kids.len();
        for ki in 0..=n {
            let k = b.kids.get(ki);
            if let Some(kb) = k {
                if out_of_flow(kb) {
                    continue;
                }
                if kb.inline {
                    pending.push(kb);
                    continue;
                }
            }
            if !pending.is_empty() {
                // words and boxes: the widest word or box (a line breaks around a box)
                widths.push(crate::text::ceil64(self.line_least64(b, &pending, cbw)));
                pending.clear();
            }
            if let Some(kb) = k {
                self.inside += 1;
                widths.push(self.min_content(kb, cbw));
                self.inside -= 1;
            }
        }
        widths.iter().copied().max().unwrap_or(0) + inner + outer
    }

    /// A flex item's max-content width measured from the container's own children: the box as a
    /// block, whatever its own display says.
    fn item_max(&mut self, it: &LBox, cbw: i32) -> i32 {
        self.intrinsic0_of(it, cbw, true, true)
    }

    /// A box's max-content outer width (panel px), held between its own min-width and max-width.
    fn intrinsic(&mut self, b: &LBox, cbw: i32) -> i32 {
        let got = self.intrinsic0(b, cbw);
        if b.inline && !b.atomic { got } else { self.hold(b, got, cbw) }
    }

    /// How wide a box shrunk to fit its content is (outer panel px) with `room` for it: its width
    /// when it says one; else as wide as its content at its widest within the room, but never
    /// narrower than its content can go (a line that may not wrap, its longest word).
    fn fit_in(&mut self, b: &LBox, room: i32, cbw: i32) -> i32 {
        let want = self.intrinsic(b, cbw);
        let v = if want > room && self.size_of(b.st.width).is_none() && b.st.fit != 1 && b.st.fit != 2 { want.min(room.max(self.min_content(b, cbw))) } else { want };
        v.max(0)
    }

    /// A flex item's max-content outer width exactly (64ths of a panel px), its whole px, and
    /// whether the first is exact: a box of text (and boxes among its words) has its padding,
    /// borders and margins as a browser keeps them (18px of padding is 23.4 on the panel, not 23)
    /// and its words' own width; any other box is as item_max() has it (whole px). Not held to its
    /// min-width and max-width: a flex item's base size is what it is without them.
    fn intrinsic64(&mut self, it: &LBox, cbw: i32) -> (i64, i32, bool) {
        let st = &it.st;
        let disp = st.display.as_deref().unwrap_or("");
        let plain = it.text.is_none()
            && it.svg.is_none()
            && !it.tag_in(&["input", "select", "textarea", "img", "canvas", "svg", "video", "audio", "iframe", "table"])
            && !disp.ends_with("flex")
            && !disp.ends_with("grid")
            && !disp.starts_with("table")
            && it.kids.iter().all(|k| k.inline || k.text.is_some() || out_of_flow(k));
        if st.fit == 1 || (st.fit == 3 && self.inside == 0) {
            // as wide as it can be at its least; or at its widest in the room of its row
            let least = self.words_least64(it, cbw).map(|v| (v, true)).unwrap_or_else(|| (self.min_content_of(it, cbw, false, true) as i64 * 64, false));
            if st.fit == 1 {
                return (least.0, crate::text::ceil64(least.0), least.1);
            }
            let most = self.intrinsic0_of(it, cbw, false, true) as i64 * 64;
            if most > (cbw as i64 * 64).max(least.0) {
                return ((cbw as i64 * 64).max(least.0), 0, false);
            }
        }
        if !plain {
            // (as the block it is laid out as, whatever its own display says)
            let v = self.item_max(it, cbw);
            return (v as i64 * 64, v, false);
        }
        let (inner, outer) = edges64_of(it, cbw);
        let (inner_px, outer_px) = edges_of(it, cbw);
        let (got, whole) = match self.size_of(st.width) {
            Some(wl) => {
                let vp = px(wl, cbw).max(0);
                (self.outer64(it, wl, cbw), (if st.border_box { vp.max(inner_px) } else { vp + inner_px }) + outer_px)
            }
            None => {
                let pending: Vec<&LBox> = it.kids.iter().filter(|k| !out_of_flow(k)).collect();
                self.inside += 1;
                let t = if pending.is_empty() { 0 } else { self.inline_max64(it, &pending, cbw) };
                self.inside -= 1;
                (t + inner + outer, crate::text::ceil64(t) + inner_px + outer_px)
            }
        };
        (got, whole, true)
    }

    fn intrinsic0(&mut self, b: &LBox, cbw: i32) -> i32 {
        self.intrinsic0_of(b, cbw, true, false)
    }

    /// intrinsic0, by its content alone when own is false; `item`: the box is a flex item, a
    /// block whatever its own display says
    fn intrinsic0_of(&mut self, b: &LBox, cbw: i32, own: bool, item: bool) -> i32 {
        self.kept(b, cbw, own, item, false)
    }

    fn intrinsic0_new(&mut self, b: &LBox, cbw: i32, own: bool, item: bool) -> i32 {
        if b.text.is_some() || (b.inline && !b.atomic && !item) {
            let mut runs = Vec::new();
            // placed out of the flow, an inline element is a box of its own: its words and its
            // edges (an absolutely placed "N" on a compass is a letter wide, so centring it by
            // half its width sets it over the middle)
            let apart = out_of_flow(b) && b.text.is_none();
            if apart {
                for k in &b.kids {
                    runs_of(k, &mut runs);
                }
            } else {
                runs_of(b, &mut runs);
            }
            // an inline element with a box of its own: its runs carry its edges already
            let (inner, outer) = if b.text.is_none() && (apart || Deco::of(b).is_none()) { edges_of(b, cbw) } else { (0, 0) };
            return run_width(&normalise(runs)) + inner + outer;
        }
        let st = &b.st;
        let (inner, outer) = edges_of(b, cbw);
        if let (Some(w), true) = (self.size_of(st.width), own) {
            let w = px(w, cbw).max(0);
            return (if st.border_box { w.max(inner) } else { w + inner }) + outer;
        }
        if own && st.fit == 1 {
            return self.min_content_of(b, cbw, false, item);
        }
        if disp_of(b) == "table" {
            let (mn, mx) = self.table_minmax(b, cbw);
            return mx.max(mn) + inner + outer;
        }
        if b.tag_in(&["input", "select", "textarea", "img", "canvas", "audio"]) {
            return self.control_w(b, cbw) + inner + outer;
        }
        if let Some(e) = &b.svg {
            // its own width (picture_w); a shape alone, as wide as its natural size (300 px)
            let vedge = vedges_of(b, cbw);
            let w = match self.picture_w(b, vedge) {
                Some(w) => w,
                None => round(crate::svg::Svg::new(e).natural().0 * sc()),
            };
            return w + inner + outer;
        }
        let flex_box = st.display.as_deref().map(|d| d.ends_with("flex")).unwrap_or(false);
        if flex_box {
            // a flex box at its widest: a row is its items side by side with its gaps between
            // them, a column its widest item; the items are the ones flex() lays out (each
            // element child, inline or not; loose text together; white space nothing)
            // (a row's sum exact, as flex() lays its items out, rounded up at the end: so its
            // items fit the row they are measured for)
            let column = st.flex_direction.starts_with("column");
            let mut widths: Vec<i64> = Vec::new();
            self.inside += 1;
            for g in flex_groups(b) {
                if let (1, None) = (g.len(), g[0].text.as_ref()) {
                    let v = self.intrinsic64(g[0], cbw).0;
                    let v = if column { v } else { self.by_basis64(g[0], v, cbw) };
                    widths.push(self.hold64(g[0], v, cbw));
                } else {
                    widths.push(self.inline_max64(b, &g, cbw));
                }
            }
            self.inside -= 1;
            let content = if column {
                widths.iter().map(|v| crate::text::ceil64(*v)).max().unwrap_or(0)
            } else {
                let gap64 = (st.gap.unwrap_or(0.0) * sc() * 64.0) as i64;
                crate::text::ceil64(widths.iter().sum::<i64>() + gap64 * (widths.len() as i64 - 1).max(0))
            };
            let got = content + inner + outer;
            if !column && st.flex_wrap.starts_with("wrap") && b.kids.iter().any(|k| k.st.basis.is_some() && k.text.is_none()) {
                // a basis can make a wrapping row's sum less than its widest item is by itself
                return got.max(self.min_content_of(b, cbw, false, item));
            }
            return got;
        }
        // a grid whose columns are all lengths: those and the gaps between them
        if st.display.as_deref().map(|d| d.ends_with("grid")).unwrap_or(false) {
            if let Some(ws) = st.grid.as_deref().and_then(grid_fixed_cols) {
                let gap_c = round(st.gap.unwrap_or(0.0) * sc());
                return ws.iter().sum::<i32>() + gap_c * (ws.len() as i32 - 1).max(0) + inner + outer;
            }
        }
        let mut widths: Vec<i32> = Vec::new();
        let mut pending: Vec<&LBox> = Vec::new();
        let n = b.kids.len();
        self.inside += 1;
        for ki in 0..=n {
            let k = b.kids.get(ki);
            if let Some(kb) = k {
                if out_of_flow(kb) {
                    continue;
                }
                if kb.inline {
                    pending.push(kb);
                    continue;
                }
            }
            if !pending.is_empty() {
                let wi = self.inline_max(b, &pending, cbw);
                widths.push(wi);
                pending.clear();
            }
            if let Some(kb) = k {
                widths.push(self.intrinsic(kb, cbw));
            }
        }
        self.inside -= 1;
        widths.iter().copied().max().unwrap_or(0) + inner + outer
    }

    /// A picture's content width when its CSS width is auto (CSS 2.2 10.3.2): a set height (of
    /// its content: `vedge`, its padding and borders down, off a border-box one) times its
    /// shape; else its own width; else, a shape alone (an svg with only a viewBox), None: as wide
    /// as it is given. An image's own size is the picture's (24 px across while it is not
    /// there); an svg's its width and height (hints from its attributes) and viewBox, 300 px
    /// across without either; a canvas's its width and height. A block image was as wide as its
    /// column, an image given only a height as wide as itself. Model: layout_model.picture_w.
    fn picture_w(&mut self, b: &LBox, vedge: i32) -> Option<i32> {
        let z = sc();
        let (own_w, ratio) = if let Some(e) = &b.svg {
            let (w, _h, r) = crate::svg::Svg::new(e).own_size();
            (if w.is_none() && r.is_none() { Some(300.0) } else { w }, r)
        } else if b.tag_is("img") {
            match self.images.size(b.attr("src").unwrap_or("")) {
                Some((w, h)) => {
                    let (w, h) = (w as f64, h as f64);
                    (Some(w), if w > 0.0 && h > 0.0 { Some(w / h) } else { None })
                }
                None => (Some(24.0), None),
            }
        } else if b.tag_is("canvas") {
            let (w, h) = canvas_size(b);
            (Some(w), if w > 0.0 && h > 0.0 { Some(w / h) } else { None })
        } else {
            return None;
        };
        if let (Some(r), Some(BoxLen::Px(v))) = (ratio, b.st.height) {
            let ch = v * z - if b.st.border_box { vedge as f64 } else { 0.0 };
            return Some(round(ch.max(0.0) * r));
        }
        own_w.map(|w| round(w * z))
    }

    /// A control's default content width (panel px); a picture's its own (picture_w).
    fn control_w(&mut self, b: &LBox, cbw: i32) -> i32 {
        let em = b.st.font_size;
        match b.tag.as_deref().unwrap_or("") {
            "canvas" | "img" => {
                let vedge = vedges_of(b, cbw);
                self.picture_w(b, vedge).unwrap_or(0)
            }
            // a browser's audio controls: 300 px across
            "audio" => round(300.0 * sc()),
            "select" => {
                // measured in the face it is drawn in (a select may set its own family): its
                // longest option, the room a browser keeps before it and for the arrow after it
                let f = fr(crate::text::kind_for(b.st.font_weight >= 600, b.st.ff, b.st.italic), round(em * sc() * 64.0));
                let widest = b.options.iter().map(|(t, _)| text_w(t, f)).max().unwrap_or_else(|| text_w("", f));
                let (start, end, _) = select_room();
                widest + start + end
            }
            "textarea" => {
                // its columns of the font's figure width, and the room a browser keeps beside them
                let cols = b.attr("cols").and_then(|c| c.trim().parse::<i32>().ok()).filter(|c| *c > 0).unwrap_or(20);
                let f = fr(crate::text::kind_for(b.st.font_weight >= 600, b.st.ff, b.st.italic), round(em * sc() * 64.0));
                cols * text_w("0", f) + round(4.5 * sc())
            }
            _ => {
                let typ = b.attr("type").map(|t| t.to_ascii_lowercase()).unwrap_or_default();
                if typ == "submit" || typ == "button" || typ == "reset" {
                    // a button input: as wide as its label, as a button is
                    let f = fr(crate::text::kind_for(b.st.font_weight >= 600, b.st.ff, b.st.italic), round(em * sc() * 64.0));
                    let ls = ls64(&b.st);
                    crate::text::ceil64(crate::text::width64(&control_text(b).0, f, ls))
                } else {
                    field_w(b, em)
                }
            }
        }
    }

    /// A field, select or text area's own content; returns the content height.
    fn control(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, w: i32, under: Rgba) -> i32 {
        let st = &b.st;
        let typ = b.attr("type").map(|t| t.to_ascii_lowercase()).unwrap_or_else(|| "text".to_string());
        if b.tag_is("input") && typ == "range" {
            // a slider as a browser draws one: its track, filled up to the thumb in the accent
            // colour, and the round thumb where its value is between min and max
            if cx.draw {
                let h = match st.height {
                    Some(BoxLen::Px(v)) => round(v * sc()),
                    _ => round(16.0 * sc()),
                };
                let (lo, hi, _, v) = range_values(b);
                let frac = if hi > lo { ((v - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.0 };
                let r = range_thumb_r(h);
                let mid = y - cx.scroll + h / 2;
                let th = round(4.0 * sc()).max(2);
                let tx = x + r + (((w - 2 * r).max(0) as f64) * frac).round() as i32;
                let off = if b.attr("disabled").is_some() { 0xC8C8C8 } else { 0x0075FF };
                cx.cv.round_rect(x, mid - th / 2, w.max(1), th, th / 2, 0xD9D9D9);
                cx.cv.round_rect(x, mid - th / 2, (tx - x).max(1), th, th / 2, off);
                cx.cv.round_rect(tx - r, mid - r, 2 * r, 2 * r, r, off);
            }
            return 0;
        }
        if b.tag_is("input") && (typ == "checkbox" || typ == "radio") {
            // (drawn with its box: native_mark)
            return 0;
        }
        let (text, ph) = control_text(b);
        let size = fz_of(st);
        let f = fr(crate::text::kind_for(st.font_weight >= 600, st.ff, st.italic), size);
        let lh = line_h(f);
        let rows = if b.tag_is("textarea") { b.attr("rows").and_then(|r| r.trim().parse::<i32>().ok()).unwrap_or(2).max(1) } else { 1 };
        // a select's words stand in its own room (select_room): its top and bottom besides
        let (sel_start, sel_end, sel_top) = if b.tag_is("select") { select_room() } else { (0, 0, 0) };
        // a field's baseline is its text's (a row or a line setting boxes on one baseline asks)
        if self.base_on && self.base.is_none() {
            self.base = Some(y + sel_top + crate::text::ascent(f));
        }
        if self.last_on {
            self.last = Some(y + sel_top + crate::text::ascent(f));
        }
        if cx.draw && b.attr("data-focus").is_some() && !b.tag_is("select") {
            // the caret: after what has been typed (at the start over a placeholder); in a text
            // area after its last line
            let typed = if ph { "" } else { text.as_str() };
            let last = typed.rsplit('\n').next().unwrap_or("");
            let line = if b.tag_is("textarea") { typed.matches('\n').count() as i32 } else { 0 };
            let tw = text_w(last, f);
            let cx0 = if b.tag_is("textarea") && tw > w - 3 { w - 3 } else { tw.min(w - 3) };
            cx.cv.fill(x + cx0.max(0) + 1, y - cx.scroll + line.min(rows - 1) * lh + 2, 2, (lh - 4).max(4), cx.t.accent);
        }
        if cx.draw && !text.is_empty() {
            let c = st.color.unwrap_or((0, 0, 0, 1.0));
            let mut fg = pack(c, under);
            if ph {
                fg = mix(pack(under, (0, 0, 0, 1.0)), fg, 140);
            }
            let run = Run { x: text.clone(), fz: size, fw: if st.font_weight >= 600 { Some(700) } else { None }, ff: st.ff, it: st.italic, ls: ls64(st), ..Default::default() };
            let node = json::obj(vec![("t", Value::Str("text".to_string())), ("x", Value::Str(text.clone())), ("r", Value::Arr(vec![run.value()]))]);
            let saved = (cx.fg, cx.bg);
            cx.fg = fg;
            cx.bg = pack(under, (0, 0, 0, 1.0));
            if b.tag_is("textarea") {
                view::rich_text(cx, &node, &[run.value()], x, y, w);
            } else if b.tag_is("select") {
                // the chosen option, cut off (not shortened) where the arrow's room begins, and
                // the arrow: Chromium's (measured at four scales, 2026-12-08), a chevron in the
                // text's colour 2 px thick, 8 px across and 4 down (whole pixels of the screen,
                // its arms through their middles), in the middle of a room 15 px across inside
                // the right border, half way down the box; none when the box is too small for it
                let pick = text.trim_end_matches('\u{25be}').trim_end().to_string();
                let s = sc();
                let (abw, asz) = ((15.0 * s) as i32, (8.0 * s) as i32);
                let (lead, y) = (sel_start, y + sel_top);
                let room = (w - lead - sel_end).max(0);
                // on one line however long (what runs past the room is not drawn)
                let wl = room.max(crate::text::ceil64(crate::text::width64(&pick, f, ls64(st))) + 4);
                let one = Run { x: pick, ..run };
                let c0 = cx.cv.get_clip();
                cx.cv.restore_clip((c0.0.max(x + lead), c0.1, c0.2.min(x + lead + room), c0.3));
                view::rich_text(cx, &node, &[one.value()], x + lead, y, wl);
                cx.cv.restore_clip(c0);
                let (rin, mid) = self.sel_box.take().unwrap_or((x + w, y - cx.scroll + lh / 2));
                let ax = rin - (abw + asz + 1) / 2;
                if asz > 0 && ax >= x && mid - asz / 2 >= y - cx.scroll - lh && mid + asz / 2 <= y - cx.scroll + 2 * lh {
                    let (a, t) = (asz as f64, 1.0);
                    let k = t / std::f64::consts::SQRT_2;
                    let top = (mid - asz / 4) as f64;
                    let (x0, bot) = (ax as f64, top + a / 2.0);
                    let v = vec![(x0 + k, top - k), (x0 - k, top + k), (x0 + a / 2.0, bot + 2.0 * k), (x0 + a + k, top + k), (x0 + a - k, top - k), (x0 + a / 2.0, bot - 2.0 * k)];
                    let (r_, g_, b_, a_) = c;
                    let ch = |v: i32| v.clamp(0, 255) as u8;
                    crate::svg::fill_polys(cx.cv, &[v], (ch(r_), ch(g_), ch(b_)), a_, (ax - 2, mid - asz, asz + 4, 2 * asz));
                }
            } else {
                // on one line, cut off at its edge, as a browser does (no "...")
                let wl = w.max(crate::text::ceil64(crate::text::width64(&text, f, ls64(st))) + 4);
                let one = Run { x: text.clone(), ..run };
                let c0 = cx.cv.get_clip();
                cx.cv.restore_clip((c0.0.max(x), c0.1, c0.2.min(x + w), c0.3));
                view::rich_text(cx, &node, &[one.value()], x, y, wl);
                cx.cv.restore_clip(c0);
            }
            cx.fg = saved.0;
            cx.bg = saved.1;
        }
        lh * rows + 2 * sel_top
    }

    /// A box's background layers, the bottom one first: each gradient (paint_grad) and picture
    /// (bg_picture) of a layer in its turn. Model (its gradients): layout_model.paint_grads.
    fn paint_layers(&mut self, cx: &mut Ctx, st: &Computed, b: &BgBoxes) {
        let Some(top) = st.grads.iter().map(|g| g.layer).chain(st.bg_pics.iter().map(|p| p.0)).max() else { return };
        for li in (0..=top).rev() {
            for g in st.grads.iter().filter(|g| g.layer == li) {
                paint_grad(cx, st, g, b);
            }
            for (_, u) in st.bg_pics.iter().filter(|p| p.0 == li) {
                self.bg_picture(cx, st, li, u, b);
            }
        }
    }

    /// A background picture: its layer's size, place and repeat from the picture's own size
    /// (bg_tiles), each tile drawn whole between the pixels its edges fall nearest, in its
    /// painting area (at most 20000 tiles). A picture was drawn at its own size or fitted, at the
    /// top left or in the middle, once.
    fn bg_picture(&mut self, cx: &mut Ctx, st: &Computed, li: usize, src: &str, b: &BgBoxes) {
        let geo = st.bg_geo.get(li).copied().unwrap_or(css::BG_GEO);
        let Some((nw, nh)) = self.images.size(src) else { return };
        let own = (nw as f64 * sc(), nh as f64 * sc());
        let (o, c) = bg_areas(&geo, b);
        let Some(t) = bg_tiles(&geo, (o.0 as f64, o.1 as f64, o.2 as f64, o.3 as f64), Some(own)) else { return };
        let saved = cx.cv.get_clip();
        let clip = (saved.0.max(c.0), saved.1.max(c.1), saved.2.min(c.0 + c.2), saved.3.min(c.1 + c.3));
        if clip.0 >= clip.2 || clip.1 >= clip.3 {
            return;
        }
        // the tiles along one axis over [lo, hi): each one's first and last pixel edges
        let span = |o: f64, size: f64, step: Option<(f64, Option<i64>)>, lo: i32, hi: i32| -> Vec<(i32, i32)> {
            let mut out = Vec::new();
            match step {
                None => out.push((o.round() as i32, (o + size).round() as i32)),
                Some((p, n)) => {
                    let (k0, k1) = match n {
                        Some(n) => (0, n - 1),
                        None => (((lo as f64 - o - size) / p).floor() as i64, ((hi as f64 - o) / p).ceil() as i64),
                    };
                    let mut k = k0;
                    while k <= k1 && out.len() <= 20000 {
                        let a = o + k as f64 * p;
                        out.push((a.round() as i32, (a + size).round() as i32));
                        k += 1;
                    }
                }
            }
            out.retain(|(a, e)| e > a && *e > lo && *a < hi);
            out
        };
        let xs = span(t.ox, t.tw, t.rx, clip.0, clip.2);
        let ys = span(t.oy, t.th, t.ry, clip.1, clip.3);
        if xs.len() * ys.len() > 20000 {
            return;
        }
        cx.cv.restore_clip(clip);
        for &(y0, y1) in ys.iter() {
            for &(x0, x1) in xs.iter() {
                self.images.draw(cx.cv, src, x0, y0, x1 - x0, y1 - y0);
            }
        }
        cx.cv.restore_clip(saved);
    }

    /// A box's picture (mask-image: url()) in its padding box (x, y, w, h on the screen): its own
    /// size (fit 0), fitted inside (1) or over it (2), at the top left or in the middle; clipped to
    /// the box. With ink: only its shape, in that colour (a mask).
    fn box_picture(&mut self, cx: &mut Ctx, src: &str, bx: (i32, i32, i32, i32), fit: u8, mid: bool, ink: Option<u32>) {
        let (x, y, w, h) = bx;
        if w <= 0 || h <= 0 || src.is_empty() {
            return;
        }
        let Some((nw, nh)) = self.images.size(src) else { return };
        let (nw, nh) = ((nw as f64 * sc()).max(1.0), (nh as f64 * sc()).max(1.0));
        let k = match fit {
            1 => (w as f64 / nw).min(h as f64 / nh),
            2 => (w as f64 / nw).max(h as f64 / nh),
            _ => 1.0,
        };
        let (dw, dh) = ((nw * k).round().max(1.0) as i32, (nh * k).round().max(1.0) as i32);
        let (dx, dy) = if mid { (x + (w - dw) / 2, y + (h - dh) / 2) } else { (x, y) };
        let saved = cx.cv.get_clip();
        cx.cv.restore_clip((saved.0.max(x), saved.1.max(y), saved.2.min(x + w), saved.3.min(y + h)));
        match ink {
            Some(c) => self.images.draw_ink(cx.cv, src, dx, dy, dw, dh, c),
            None => self.images.draw(cx.cv, src, dx, dy, dw, dh),
        }
        cx.cv.restore_clip(saved);
    }

    /// An image or svg box, sized as the reference: returns the content height.
    /// A canvas: a box of its own shape (its width and height attributes, 300 by 150 when not
    /// given) at the width given, as tall as that shape makes it unless its height is set.
    /// Nothing is drawn here: the game frame shows what the page draws on it, in this box (the
    /// target tells the view where). Returns the content height.
    fn canvas_box(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, w: i32, kid_h: Option<i32>) -> i32 {
        let frame = b.attr("data-cv").map(frame_id).unwrap_or(false);
        let h = if frame {
            // a frame (an iframe's page): the height its box is given (set, stretched, its share
            // of a column), else its height attribute, else 150, as a browser's iframe (it has
            // no shape of its own to keep)
            match (kid_h, b.st.height) {
                (Some(kh), _) if kh > 0 => kh,
                (_, Some(BoxLen::Px(v))) => round(v * sc()),
                _ => round(canvas_size(b).1 * sc()).max(1),
            }
        } else {
            match (b.st.height, kid_h) {
                (Some(BoxLen::Px(v)), _) => round(v * sc()),
                // the height its aspect-ratio gives its box
                (_, Some(kh)) if b.st.aspect.is_some() && kh > 0 => kh,
                _ => {
                    let (aw, ah) = canvas_size(b);
                    round(w as f64 * ah / aw).max(1)
                }
            }
        };
        // its max-height and min-height hold its box (its drawing fills the box it is given, as
        // a browser draws a canvas: a face 78vh high at most in a short panel)
        let mut h = h;
        if let Some(BoxLen::Px(mx)) = b.st.max_height {
            h = h.min(round(mx * sc()).max(1));
        }
        if let Some(BoxLen::Px(mn)) = b.st.min_height {
            h = h.max(round(mn * sc()));
        }
        // a canvas on a layer that ignores taps: one that covers the screen is a page's
        // background effect and is not shown at all; a smaller one (a map laid over a game) is
        // shown, and taps pass through it to what is under (its target has no size)
        if cx.draw {
            if let Some(id) = b.attr("data-cv") {
                if !id.is_empty() && (id.bytes().all(|c| c.is_ascii_digit()) || frame) {
                    let effect = b.st.inert && w * 5 >= scr_w() * 4 && h * 5 >= self.view_h.min(scr_h()) * 4;
                    if !effect {
                        let (tw, th) = if b.st.inert { (0, 0) } else { (w, h) };
                        self.h3.push((x, y - cx.scroll, tw, th, format!("{{\"t\":\"game\",\"id\":\"{}\"}}", id), String::new()));
                        self.cv_seen(cx, id, x, y - cx.scroll, w, h);
                    }
                }
            }
        }
        h
    }

    /// An audio element with its controls (one without them is not built): 300 by 54 px unless
    /// the page sizes it, its controls drawn in it as a browser draws them (`draw_audio`), in
    /// the middle of where its box is exactly (rem: 64ths of a px past y). Returns the content
    /// height, to the pixel and exactly (64ths of a px: a column of them goes down the page as a
    /// browser's does).
    fn audio_box(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, w: i32, kid_h: Option<i32>, rem: i64) -> (i32, i64) {
        let s = sc();
        // its height to the pixel and exactly (the controls sit in the middle of the exact one)
        let (mut h, mut hf) = match (kid_h, b.st.height) {
            (Some(kh), _) if kh > 0 => (kh, kh as f64),
            (_, Some(BoxLen::Px(v))) => (round(v * s), v * s),
            _ => (round(54.0 * s), 54.0 * s),
        };
        if let Some(BoxLen::Px(mx)) = b.st.max_height {
            if round(mx * s) < h {
                h = round(mx * s).max(1);
                hf = mx * s;
            }
        }
        if let Some(BoxLen::Px(mn)) = b.st.min_height {
            if round(mn * s) > h {
                h = round(mn * s);
                hf = mn * s;
            }
        }
        if cx.draw && w > 0 && h > 0 {
            draw_audio(cx.cv, x, y - cx.scroll, w, h, hf, rem as f64 / 64.0);
        }
        (h, (hf * 64.0) as i64)
    }

    /// A canvas met while the page is drawn (see `cv_mode`): its whole box, the part of it
    /// that shows inside the boxes that clip it, and what the page has drawn there so far.
    fn cv_seen(&mut self, cx: &mut Ctx, id: &str, x: i32, y: i32, w: i32, h: i32) {
        match self.cv_mode {
            1 => {
                let c = cx.cv.get_clip();
                let vis = (x.max(c.0), y.max(c.1), (x + w).min(c.2), (y + h).min(c.3));
                let mut under = Vec::new();
                if vis.2 > vis.0 && vis.3 > vis.1 {
                    let sw = scr_w();
                    for yy in vis.1..vis.3 {
                        let r = (yy * sw) as usize;
                        match cx.cv.px.get(r + vis.0 as usize..r + vis.2 as usize) {
                            Some(row) => under.extend_from_slice(row),
                            None => under.extend(std::iter::repeat(0).take((vis.2 - vis.0) as usize)),
                        }
                    }
                }
                self.cvs.push(CvLayer { id: id.to_string(), rect: (x, y, w, h), vis, under, rgb: Vec::new(), a: Vec::new() });
            }
            2 | 3 => {
                if let Some(l) = self.cvs.get(self.cv_at) {
                    let v = l.vis;
                    cx.cv.fill(v.0, v.1, v.2 - v.0, v.3 - v.1, if self.cv_mode == 2 { 0x0000_0000 } else { 0x00ff_ffff });
                }
                self.cv_at += 1;
            }
            _ => {}
        }
    }

    fn pictured(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, w: i32, under: Rgba, kid_h: Option<i32>) -> i32 {
        let st = &b.st;
        if let Some(e) = &b.svg {
            let mut sv = crate::svg::Svg::new(e);
            let (nw, nh) = sv.natural();
            // the height its box was given (a percentage of a box of known height, a row that
            // stretches it): the drawing fills it as its preserveAspectRatio says
            let h = match (kid_h, st.height) {
                (Some(k), _) if k > 0 => k,
                (_, Some(BoxLen::Px(v))) => round(v * sc()),
                _ if nw > 0.0 => round(w as f64 * nh / nw).max(1),
                _ => round(nh * sc()),
            };
            if cx.draw {
                // what the drawing is scaled to: its exact size on the screen where its box is
                // that rounded (a length in px, or its own width and height), as Chrome scales
                // it; else its box
                let z = sc();
                let ew = match st.width {
                    Some(BoxLen::Px(v)) => v * z,
                    _ => nw * z,
                };
                let ew = if round(ew) == w { ew } else { w as f64 };
                let eh = match st.height {
                    Some(BoxLen::Px(v)) => v * z,
                    _ if nw > 0.0 => ew * nh / nw,
                    _ => nh * z,
                };
                let eh = if round(eh) == h { eh } else { h as f64 };
                sv.exact = Some((ew, eh));
                sv.z = z;
                let cur = pack(st.color.unwrap_or((0, 0, 0, 1.0)), under);
                sv.draw(cx.cv, x, y - cx.scroll, w, h, (((cur >> 16) & 255) as u8, ((cur >> 8) & 255) as u8, (cur & 255) as u8));
            }
            return h;
        }
        let src = b.attr("src").unwrap_or("").to_string();
        let nat = self.images.size(&src);
        let h = match (kid_h, st.height) {
            // the height its box was given (a percentage of a box of known height, a row that
            // stretches it): the picture fills it, as its object-fit says
            (Some(k), _) if k > 0 && b.tag_is("img") => k,
            (_, Some(BoxLen::Px(v))) => round(v * sc()),
            _ => {
                let hattr = b.attr("height").and_then(num_attr);
                if hattr.is_some() && b.attr("width").is_some() && nat.is_none() {
                    round(hattr.unwrap_or(24.0) * sc())
                } else if let Some((nw, nh)) = nat.filter(|n| n.0 > 0) {
                    round(w as f64 * nh as f64 / nw as f64).max(1)
                } else if let Some(hv) = hattr {
                    round(hv * sc())
                } else {
                    round(24.0 * sc())
                }
            }
        };
        if cx.draw {
            if nat.is_some() {
                // object-fit: the picture kept in proportion inside its box (contain), over it
                // and cut to it (cover), or at its own size (none); stretched to it otherwise
                match st.obj_fit {
                    1 | 2 => self.box_picture(cx, &src, (x, y - cx.scroll, w, h), st.obj_fit, true, None),
                    3 => self.box_picture(cx, &src, (x, y - cx.scroll, w, h), 0, true, None),
                    _ => self.images.draw(cx.cv, &src, x, y - cx.scroll, w, h),
                }
            } else {
                cx.cv.round_rect(x, y - cx.scroll, w, h, 4, mix(pack(under, (0, 0, 0, 1.0)), 0x888888, 60));
            }
        }
        h
    }

    /// A line of atomic boxes, wrapping, bottom-aligned, a space apart. Returns the height.
    /// Column widths for a grid-template-columns value at width w.
    fn grid_columns(&self, tpl: &str, w: i32, gap: i32, n_items: usize, floors: Option<&[i32]>) -> Vec<i32> {
        let tpl = tpl.trim().to_ascii_lowercase();
        // repeat(auto-fit|auto-fill, minmax(min, 1fr))
        if let Some(inner) = tpl.strip_prefix("repeat(").and_then(|s| s.strip_suffix(')')) {
            let parts: Vec<&str> = inner.splitn(2, ',').collect();
            if parts.len() == 2 {
                let kind = parts[0].trim();
                let rest = parts[1].trim();
                if kind == "auto-fit" || kind == "auto-fill" {
                    if let Some(mm) = rest.strip_prefix("minmax(").and_then(|s| s.strip_suffix(')')) {
                        let mn_s = mm.split(',').next().unwrap_or("0").trim();
                        let panel = Panel { w: scr_w() as f64, h: scr_h() as f64 };
                        let mn = px(BoxLen::Px(css::length(mn_s, ROOT_PX, 0.0, &panel).unwrap_or(0.0)), w);
                        let mut n = ((w + gap) / (mn + gap).max(1)).max(1);
                        if kind == "auto-fit" {
                            n = n.min(n_items as i32).max(1);
                        }
                        // n columns sharing the row exactly (each ends where its share ends, rounded)
                        let room = (w - gap * (n - 1)).max(0) as f64;
                        return (0..n).map(|k| round(room * (k + 1) as f64 / n as f64) - round(room * k as f64 / n as f64)).collect();
                    }
                } else if let Ok(n) = kind.parse::<usize>() {
                    let expanded = std::iter::repeat(rest.trim()).take(n).collect::<Vec<_>>().join(" ");
                    return self.grid_columns(&expanded, w, gap, n_items, floors);
                }
            }
        }
        let mut parts: Vec<String> = Vec::new();
        let mut rest = tpl.as_str();
        while !rest.trim().is_empty() {
            rest = rest.trim_start();
            if rest.starts_with("minmax(") {
                let end = rest.find(')').map(|e| e + 1).unwrap_or(rest.len());
                parts.push(rest[..end].to_string());
                rest = &rest[end..];
            } else {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                parts.push(rest[..end].to_string());
                rest = &rest[end..];
            }
        }
        let panel = Panel { w: scr_w() as f64, h: scr_h() as f64 };
        // each track: (base px, fr weight; 0 = a fixed track), as the reference
        let mut tracks: Vec<(i32, f64)> = Vec::new();
        // the track's minimum is its content's (1fr, minmax(auto, 1fr), auto), not a length
        let mut auto_min: Vec<bool> = Vec::new();
        for part in &parts {
            if let Some(fr) = part.strip_suffix("fr") {
                tracks.push((0, fr.parse::<f64>().unwrap_or(1.0)));
                auto_min.push(true);
            } else if let Some(inner) = part.strip_prefix("minmax(").map(|s| s.strip_suffix(')').unwrap_or(s)) {
                let (lo, hi) = match inner.find(',') {
                    Some(k) => (&inner[..k], &inner[k + 1..]),
                    None => (inner, ""),
                };
                let base = track_len(lo, w, &panel);
                let hi = if hi.trim().is_empty() { "1fr" } else { hi.trim() };
                if let Some(fr) = hi.strip_suffix("fr") {
                    tracks.push((base, fr.parse::<f64>().unwrap_or(1.0)));
                    auto_min.push(matches!(lo.trim(), "auto" | "min-content" | "max-content"));
                } else {
                    tracks.push((base.max(track_len(hi, w, &panel)), 0.0));
                    auto_min.push(false);
                }
            } else if let Some(pct) = part.strip_suffix('%') {
                tracks.push(((w as f64 * pct.parse::<f64>().unwrap_or(0.0) / 100.0) as i32, 0.0));
                auto_min.push(false);
            } else {
                match css::length(part, ROOT_PX, 0.0, &panel) {
                    Some(l) => {
                        tracks.push((round(l * sc()), 0.0));
                        auto_min.push(false);
                    }
                    None => {
                        tracks.push((0, 1.0));
                        auto_min.push(true);
                    }
                }
            }
        }
        if tracks.is_empty() {
            return vec![w];
        }
        if let Some(fl) = floors {
            // a flexible column is never narrower than the box that sits in it alone can go (a
            // browser's rule for 1fr): a lone box in one of twelve columns keeps its words whole
            for i in 0..tracks.len().min(fl.len()) {
                if auto_min[i] && tracks[i].1 > 0.0 && fl[i] > tracks[i].0 {
                    tracks[i].0 = fl[i];
                }
            }
        }
        let free = w - gap * (tracks.len() as i32 - 1) - tracks.iter().filter(|t| t.1 == 0.0).map(|t| t.0).sum::<i32>();
        let flex: Vec<usize> = (0..tracks.len()).filter(|&i| tracks[i].1 > 0.0).collect();
        let mut frozen: Vec<usize> = Vec::new();
        let (live, space, tf) = loop {
            let live: Vec<usize> = flex.iter().copied().filter(|i| !frozen.contains(i)).collect();
            let space = (free - frozen.iter().map(|&i| tracks[i].0).sum::<i32>()).max(0);
            let s: f64 = live.iter().map(|&i| tracks[i].1).sum();
            let tf = if s == 0.0 { 1.0 } else { s };
            let over: Vec<usize> = live.iter().copied().filter(|&i| tracks[i].0 > (space as f64 * tracks[i].1 / tf) as i32).collect();
            if over.is_empty() {
                break (live, space, tf);
            }
            frozen.extend(over);
        };
        let mut out: Vec<i32> = tracks.iter().map(|t| t.0).collect();
        // the flexible tracks share the space exactly, as a browser's (fractions of a pixel): each
        // one ends where its share so far ends, rounded, so that tracks spanned together are as
        // wide as their shares (twelve columns of a row are the whole row)
        let mut at = 0.0f64;
        for &i in &live {
            let from = round(at);
            at += space as f64 * tracks[i].1 / tf;
            out[i] = round(at) - from;
        }
        out
    }

    /// Where an item sits on n columns: (first column, or None for the next free one; span),
    /// from grid-column (span N, a / b, a / span N, span N / b, 1 / -1) or its start and end.
    fn grid_col_of(st: &Computed, n: i32) -> (Option<i32>, i32) {
        let spec = st.grid_col.clone().unwrap_or_default();
        let (s, e) = if !spec.is_empty() {
            match spec.find('/') {
                Some(k) => (spec[..k].trim().to_string(), spec[k + 1..].trim().to_string()),
                None => (spec.trim().to_string(), String::new()),
            }
        } else {
            (st.grid_col_start.clone().unwrap_or_default(), st.grid_col_end.clone().unwrap_or_default())
        };
        let s = if s.is_empty() { "auto".to_string() } else { s };
        let e = if e.is_empty() { "auto".to_string() } else { e };
        let line = |t: &str| -> Option<i32> {
            let k = t.parse::<i32>().ok()?;
            if k == 0 {
                return None;
            }
            Some(if k > 0 { (k - 1).max(0).min(n) } else { (n + 1 + k).max(0) })
        };
        let spn = |t: &str| -> Option<i32> {
            let rest = t.strip_prefix("span")?;
            if !rest.starts_with(char::is_whitespace) {
                return None;
            }
            let d = rest.trim_start();
            if d.is_empty() || !d.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            d.parse::<i32>().ok()
        };
        if let Some(sp) = spn(s.as_str()) {
            return match line(e.as_str()) {
                Some(le) => (Some((le - sp).max(0)), sp),
                None => (None, sp),
            };
        }
        if let Some(ls) = line(s.as_str()) {
            if let Some(sp) = spn(e.as_str()) {
                return (Some(ls), sp);
            }
            if let Some(le) = line(e.as_str()) {
                if le != ls {
                    return (Some(ls.min(le)), (le - ls).abs());
                }
            }
            return (Some(ls), 1);
        }
        if let Some(sp) = spn(e.as_str()) {
            return (None, sp);
        }
        if let Some(le) = line(e.as_str()) {
            return (Some((le - 1).max(0)), 1);
        }
        (None, 1)
    }

    /// Each item's (row, first column, span) on n columns, placed row by row as a browser does
    /// (sparse): an item with a first column starts a new row if that column is behind.
    fn grid_place(items: &[&LBox], n: i32) -> Vec<(i32, i32, i32)> {
        let mut out = Vec::with_capacity(items.len());
        let (mut row, mut col) = (0i32, 0i32);
        for it in items.iter() {
            let (start, span) = Self::grid_col_of(&it.st, n);
            let mut span = span.min(n).max(1);
            match start {
                Some(st0) => {
                    let st0 = st0.min(n - 1).max(0);
                    span = span.min(n - st0);
                    if st0 < col {
                        row += 1;
                    }
                    col = st0;
                }
                None => {
                    if col + span > n {
                        row += 1;
                        col = 0;
                    }
                }
            }
            out.push((row, col, span));
            col += span;
            if col >= n {
                row += 1;
                col = 0;
            }
        }
        out
    }

    /// How a grid item sits across its cell (w wide): (from the cell's left, its width). With
    /// justify-self (else the grid's justify-items) start, center or end it is as wide as its
    /// content at its widest within the cell; stretch (normal) takes the cell.
    fn grid_across(&mut self, grid: &LBox, it: &LBox, w: i32) -> (i32, i32) {
        let own = if it.tag.is_some() { it.st.justify_self.as_deref().filter(|v| *v != "auto") } else { None };
        match grid_side(own.or(grid.st.justify_items.as_deref())) {
            0 => (0, w),
            k => {
                let iw = self.fit_in(it, w, w);
                (if k == 1 { (w - iw) / 2 } else if k == 3 { w - iw } else { 0 }, iw)
            }
        }
    }

    /// How far down its row (rh64 tall, 64ths) a grid item of its own height (ih64) sits: none
    /// when it is stretched to the row (align-self, else the grid's align-items: stretch or
    /// normal), else from the row's top: start, center or end.
    fn grid_down(&self, grid: &LBox, it: &LBox, rh64: i64, ih64: i64) -> Option<i64> {
        let own = if it.tag.is_some() { it.st.align_self.as_deref().filter(|v| *v != "auto") } else { None };
        match grid_side(own.or(grid.st.align_items.as_deref())) {
            0 => None,
            1 => Some((rh64 - ih64) / 2),
            3 => Some(rh64 - ih64),
            _ => Some(0),
        }
    }

    /// A grid whose rows are written out or whose items are put on rows: those with a row of
    /// their own first (grid-row: its line, then span or end), the rest in order in the first
    /// free cells from the start; each row its track's length, or its items' (one row high)
    /// within the least and most its track allows (minmax); an item spanning rows as tall as
    /// they are with their gaps. A grid of a set height shares what its content rows leave of it.
    /// Returns the height.
    #[allow(clippy::too_many_arguments)]
    fn grid_rows(&mut self, cx: &mut Ctx, b: &LBox, items: &[&LBox], cols: &[i32], lefts: &[i32], gap_c: i32, gap_r64: i64, x: i32, y: i32, under: Rgba, kid_h: Option<i32>, rem: i64) -> i32 {
        let st = &b.st;
        let n = cols.len().max(1) as i32;
        let tracks = grid_row_tracks(st.grid_rows.as_deref().unwrap_or(""), kid_h);
        // where each item goes: (row, column, columns, rows)
        let mut place: Vec<(i32, i32, i32, i32)> = vec![(0, 0, 1, 1); items.len()];
        let mut taken: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
        let free = |taken: &std::collections::HashSet<(i32, i32)>, r: i32, c: i32, cs: i32, rs: i32| (0..rs).all(|q| (0..cs).all(|k| c + k < n && !taken.contains(&(r + q, c + k))));
        for (i, it) in items.iter().enumerate() {
            if let Some((r0, rs)) = grid_row_of(&it.st) {
                let (c_at, span) = Self::grid_col_of(&it.st, n);
                let span = span.min(n).max(1);
                let c0 = match c_at {
                    Some(c) => c.min(n - 1).max(0),
                    None => (0..n).find(|&c| free(&taken, r0, c, span, rs)).unwrap_or(0),
                };
                let span = span.min(n - c0).max(1);
                for q in 0..rs {
                    for k in 0..span {
                        taken.insert((r0 + q, c0 + k));
                    }
                }
                place[i] = (r0, c0, span, rs);
            }
        }
        let (mut cur_r, mut cur_c) = (0i32, 0i32);
        for (i, it) in items.iter().enumerate() {
            if grid_row_of(&it.st).is_some() {
                continue;
            }
            let (c_at, span) = Self::grid_col_of(&it.st, n);
            let span = span.min(n).max(1);
            let mut r = cur_r;
            let mut c = match c_at {
                Some(c) => c.min(n - 1).max(0),
                None => cur_c,
            };
            if c_at.is_some() && c < cur_c {
                r += 1;
            }
            // one that does not fit in what is left of the row goes on to the next (grid_place)
            if c_at.is_none() && c + span > n {
                c = 0;
                r += 1;
            }
            loop {
                let sp = span.min(n - c).max(1);
                if free(&taken, r, c, sp, 1) || r > 10000 {
                    break;
                }
                if c_at.is_some() {
                    r += 1;
                } else {
                    c += 1;
                    if c + span > n {
                        c = 0;
                        r += 1;
                    }
                }
            }
            let span = span.min(n - c).max(1);
            for k in 0..span {
                taken.insert((r, c + k));
            }
            place[i] = (r, c, span, 1);
            cur_r = r;
            cur_c = c + span;
            if cur_c >= n {
                cur_r += 1;
                cur_c = 0;
            }
        }
        let rows = (place.iter().map(|p| p.0 + p.3).max().unwrap_or(0) as usize).max(tracks.len());
        let width_of = |p: &(i32, i32, i32, i32)| -> i32 {
            let c0 = p.1 as usize;
            let c1 = (c0 + p.2 as usize).min(cols.len());
            cols[c0..c1].iter().sum::<i32>() + gap_c * (p.2 - 1)
        };
        // each row: its items one row high at their tallest, within what its track allows
        let mut rh: Vec<i64> = vec![0; rows];
        let mut fits: Vec<(i32, i32, i64)> = Vec::with_capacity(items.len());
        let draw0 = cx.draw;
        cx.draw = false;
        for (k, it) in items.iter().enumerate() {
            let p = place[k];
            let (dx, iw) = self.grid_across(b, it, width_of(&p));
            self.block_item(cx, it, 0, 0, (width_of(&p), iw), under, 0);
            fits.push((dx, iw, self.ex.0));
            if p.3 == 1 {
                rh[p.0 as usize] = rh[p.0 as usize].max(self.ex.0);
            }
        }
        cx.draw = draw0;
        for (r, v) in rh.iter_mut().enumerate() {
            let (lo, hi) = tracks.get(r).copied().unwrap_or((0, i64::MAX));
            *v = (*v).max(lo).min(hi);
        }
        // a grid of a set height: its rows sized by what is in them share out what is left
        if let Some(inner) = kid_h {
            let used = rh.iter().sum::<i64>() + gap_r64 * (rows as i64 - 1).max(0);
            let inner = inner as i64 * 64;
            let grow: Vec<usize> = (0..rows).filter(|&r| tracks.get(r).map(|t| t.1 == i64::MAX).unwrap_or(true)).collect();
            if inner > used && !grow.is_empty() {
                let adds = share((inner - used) as i32, &vec![0; grow.len()]);
                for (r, a) in grow.iter().zip(adds) {
                    rh[*r] += a as i64;
                }
            }
        }
        // each row's exact top, and the grid's height
        let mut tops: Vec<i64> = Vec::with_capacity(rows);
        let mut acc = rem;
        for r in 0..rows {
            tops.push(acc);
            acc += rh[r] + if r + 1 < rows { gap_r64 } else { 0 };
        }
        if cx.draw {
            for (k, it) in items.iter().enumerate() {
                let p = place[k];
                let r0 = p.0 as usize;
                let r1 = ((p.0 + p.3) as usize).min(rows).max(r0 + 1) - 1;
                let at = r64(tops[r0]);
                let hgt = r64(tops[r1] + rh[r1]) - at;
                let w = width_of(&p);
                let (dx, iw, ih64) = fits[k];
                match self.grid_down(b, it, tops[r1] + rh[r1] - tops[r0], ih64) {
                    None => {
                        self.yf = tops[r0] - at as i64 * 64;
                        self.block_item(cx, it, x + lefts[p.1 as usize] + dx, y + at, (w, iw), under, (hgt - vmargins(it, w)).max(0));
                    }
                    Some(dy64) => {
                        let top = r64(tops[r0] + dy64);
                        self.yf = tops[r0] + dy64 - top as i64 * 64;
                        self.block_item(cx, it, x + lefts[p.1 as usize] + dx, y + top, (w, iw), under, 0);
                    }
                }
            }
        }
        self.fex = Some(acc - rem);
        r64(acc)
    }

    /// A grid's items placed on its columns (spans and lines as written, the rest in order),
    /// each row as tall as its tallest item; a grid of a set height (kid_h) shares out what its
    /// rows leave of it among them. Returns the height.
    #[allow(clippy::too_many_arguments)]
    fn grid(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, w: i32, under: Rgba, kid_h: Option<i32>, rem: i64) -> i32 {
        let st = &b.st;
        for k in b.kids.iter() {
            if out_of_flow(k) {
                self.static_pos.insert(uid(k), (x, y));
            }
        }
        // its items: each element child; loose text, a run of it together, in an anonymous box
        // of its own (what it inherits, nothing of the grid's own box), as a browser wraps it
        let mut anons: Vec<LBox> = Vec::new();
        let mut plan_k: Vec<(bool, usize)> = Vec::new();
        let mut run: Vec<LBox> = Vec::new();
        for (ki, k) in b.kids.iter().enumerate() {
            if out_of_flow(k) {
                continue;
            }
            if let Some(t) = &k.text {
                if !t.trim().is_empty() {
                    run.push(clone_box(k));
                }
                continue;
            }
            if !run.is_empty() {
                anons.push(anon_box(b, std::mem::take(&mut run)));
                plan_k.push((true, anons.len() - 1));
            }
            plan_k.push((false, ki));
        }
        if !run.is_empty() {
            anons.push(anon_box(b, run));
            plan_k.push((true, anons.len() - 1));
        }
        let mut items: Vec<&LBox> = plan_k.iter().map(|&(a, i)| if a { &anons[i] } else { &b.kids[i] }).collect();
        if items.is_empty() {
            return 0;
        }
        // placed in their order (lowest first; the page's order among equals)
        items.sort_by_key(|k| if k.tag.is_some() { k.st.order } else { 0 });
        let gap_c = round(st.gap.unwrap_or(0.0) * sc());
        // rows go down the page exactly (64ths of a px)
        let gap_r64 = (st.row_gap.or(st.gap).unwrap_or(0.0) * sc() * 64.0) as i64;
        let cols = match &st.grid {
            Some(g) => self.grid_columns(g, w, gap_c, items.len(), None),
            None => vec![w],
        };
        let n = cols.len().max(1);
        let place = Self::grid_place(&items, n as i32);
        // what each column's lone boxes need at the least (their min-width, else their longest
        // word or widest fixed piece), then the columns again with those as floors
        let cols = if st.grid.is_some() && n > 1 {
            let mut floors: Vec<i32> = vec![0; n];
            for (k, pl) in place.iter().enumerate() {
                if pl.2 == 1 && pl.1 >= 0 && (pl.1 as usize) < n {
                    let f = self.track_floor(items[k], w);
                    if f > floors[pl.1 as usize] {
                        floors[pl.1 as usize] = f;
                    }
                }
            }
            if floors.iter().any(|f| *f != 0) {
                self.grid_columns(st.grid.as_deref().unwrap_or(""), w, gap_c, items.len(), Some(&floors[..]))
            } else {
                cols
            }
        } else {
            cols
        };
        if cx.draw && cols.len() >= 4 && cols.iter().all(|&c| c < 100) && place.iter().all(|p| p.2 == 1) {
            note_squeeze(format!(
                "{} columns of {} px in {} (display grid, grid-template-columns {:?}, {} items)",
                cols.len(), cols.iter().sum::<i32>() / (cols.len() as i32).max(1), ident(b), st.grid.clone().unwrap_or_default(), items.len()
            ));
        }
        let mut lefts: Vec<i32> = Vec::with_capacity(n);
        let mut acc = 0;
        for c in cols.iter() {
            lefts.push(acc);
            acc += c + gap_c;
        }
        // rows written out (grid-template-rows) or items put on rows of their own (grid-row):
        // each row its track's size (a length) or its items', in the least and most it may be
        if st.grid_rows.is_some() || items.iter().any(|it| grid_row_of(&it.st).is_some()) {
            return self.grid_rows(cx, b, &items, &cols, &lefts, gap_c, gap_r64, x, y, under, kid_h, rem);
        }
        let rows = place.iter().map(|p| p.0).max().unwrap_or(0) + 1;
        // each row's items, their widths, and the row's height: its tallest item's (exactly)
        #[allow(clippy::type_complexity)]
        let mut plan: Vec<(Vec<(&LBox, (i32, i32, i32))>, Vec<i32>, i64, Vec<(i32, i32, i64)>)> = Vec::new();
        for r in 0..rows {
            let row: Vec<(&LBox, (i32, i32, i32))> = items.iter().zip(place.iter()).filter(|(_, p)| p.0 == r).map(|(it, p)| (*it, *p)).collect();
            if row.is_empty() {
                continue;
            }
            let widths: Vec<i32> = row
                .iter()
                .map(|(_, p)| {
                    let c0 = p.1 as usize;
                    let c1 = (c0 + p.2 as usize).min(n);
                    cols[c0..c1].iter().sum::<i32>() + gap_c * (p.2 - 1)
                })
                .collect();
            let draw0 = cx.draw;
            cx.draw = false;
            let mut rh64: i64 = 0;
            let mut fits: Vec<(i32, i32, i64)> = Vec::with_capacity(row.len());
            for (k, (it, _)) in row.iter().enumerate() {
                let (dx, iw) = self.grid_across(b, it, widths[k]);
                self.block_item(cx, it, 0, 0, (widths[k], iw), under, 0);
                rh64 = rh64.max(self.ex.0);
                fits.push((dx, iw, self.ex.0));
            }
            cx.draw = draw0;
            plan.push((row, widths, rh64, fits));
        }
        // a grid of a set height: its rows (sized by what is in them) share out what they leave
        // of it, as a browser stretches a grid's auto rows (its items stretch with them)
        if let Some(inner) = kid_h {
            let used = plan.iter().map(|p| p.2).sum::<i64>() + gap_r64 * (plan.len() as i64 - 1).max(0);
            let inner = inner as i64 * 64;
            if inner > used && !plan.is_empty() {
                let adds = share((inner - used) as i32, &vec![0; plan.len()]);
                for (p, a) in plan.iter_mut().zip(adds) {
                    p.2 += a as i64;
                }
            }
        }
        // each row where its exact top rounds to
        let mut acc: i64 = rem;
        let last = plan.len().saturating_sub(1);
        for (i, (row, widths, rh64, fits)) in plan.iter().enumerate() {
            let at = r64(acc);
            let rh = r64(acc + rh64) - at;
            if cx.draw {
                for (k, (it, p)) in row.iter().enumerate() {
                    let (dx, iw, ih64) = fits[k];
                    match self.grid_down(b, it, *rh64, ih64) {
                        None => {
                            self.yf = acc - at as i64 * 64;
                            self.block_item(cx, it, x + lefts[p.1 as usize] + dx, y + at, (widths[k], iw), under, (rh - vmargins(it, widths[k])).max(0));
                        }
                        Some(dy64) => {
                            let top = r64(acc + dy64);
                            self.yf = acc + dy64 - top as i64 * 64;
                            self.block_item(cx, it, x + lefts[p.1 as usize] + dx, y + top, (widths[k], iw), under, 0);
                        }
                    }
                }
            }
            acc += rh64 + if i < last { gap_r64 } else { 0 };
        }
        self.fex = Some(acc - rem);
        r64(acc)
    }

    /// An item of a flex row or grid: an inline box becomes a block of its own (blockified).
    /// A table's columns (panel px): each one's least and wanted width, whether a cell set its
    /// width (a fixed column takes that width and no more), and the percentage of the table a
    /// cell asked for (with that cell's padding and borders). Cells of one column first, then
    /// cells spanning more, their excess shared over the columns they span.
    fn table_cols(&mut self, g: &TGrid, b: &LBox, w: i32) -> (Vec<i32>, Vec<i32>, Vec<bool>, Vec<(f64, i32)>) {
        // remembered by the table's own number (its copies in a flex row share it)
        if b.id == 0 {
            return self.table_cols0(g, b, w);
        }
        let key = (b.id, w);
        if let Some(got) = self.tcols.get(&key) {
            return got.clone();
        }
        let out = self.table_cols0(g, b, w);
        self.tcols.insert(key, out.clone());
        out
    }

    fn table_cols0(&mut self, g: &TGrid, b: &LBox, w: i32) -> (Vec<i32>, Vec<i32>, Vec<bool>, Vec<(f64, i32)>) {
        let n = g.ncols;
        let sh = if b.st.collapse { 0 } else { round(b.st.spacing.map(|s| s.0).unwrap_or(0.0) * sc()) };
        let mut cmin = vec![0i32; n];
        let mut cmax = vec![0i32; n];
        let mut fixed = vec![false; n];
        let mut fix_w = vec![0i32; n];
        let mut pct: Vec<(f64, i32)> = vec![(0.0, 0); n];
        let mut order: Vec<usize> = (0..g.cells.len()).collect();
        order.sort_by_key(|&i| g.cells[i].cs);
        for &i in order.iter() {
            let c = &g.cells[i];
            let st = &c.b.st;
            let (inner, _) = edges_of(c.b, w);
            let lo = self.min_content_of(c.b, w, false, false);
            let hi = self.intrinsic0_of(c.b, w, false, false).max(lo);
            let (lo, hi, spec) = match st.width {
                Some(wl @ BoxLen::Px(_)) => {
                    let sw = px(wl, w);
                    let sw = if st.border_box { sw } else { sw + inner };
                    (lo.max(sw), lo.max(sw), Some(sw))
                }
                _ => (lo, hi, None),
            };
            if c.cs == 1 {
                cmin[c.col] = cmin[c.col].max(lo);
                cmax[c.col] = cmax[c.col].max(hi);
                if let Some(sw) = spec {
                    fixed[c.col] = true;
                    fix_w[c.col] = fix_w[c.col].max(sw);
                }
                if let Some(BoxLen::Pct(p)) = st.width {
                    if p > pct[c.col].0 {
                        pct[c.col] = (p, if st.border_box { 0 } else { inner });
                    }
                }
                continue;
            }
            let span: Vec<usize> = (c.col..(c.col + c.cs).min(n)).collect();
            let gaps = sh * (span.len() as i32 - 1);
            let have = span.iter().map(|&k| cmin[k]).sum::<i32>() + gaps;
            if lo > have {
                let ws: Vec<i32> = span.iter().map(|&k| cmax[k]).collect();
                for (j, add) in share(lo - have, &ws).into_iter().enumerate() {
                    cmin[span[j]] += add;
                }
            }
            let have = span.iter().map(|&k| cmax[k]).sum::<i32>() + gaps;
            if hi > have {
                let ws: Vec<i32> = span.iter().map(|&k| cmax[k]).collect();
                for (j, add) in share(hi - have, &ws).into_iter().enumerate() {
                    cmax[span[j]] += add;
                }
            }
        }
        for k in 0..n {
            if fixed[k] {
                cmax[k] = fix_w[k].max(cmin[k]);
            }
            cmax[k] = cmax[k].max(cmin[k]);
        }
        (cmin, cmax, fixed, pct)
    }

    /// The space a table's own grid takes beside its columns (panel px): border-spacing before,
    /// between and after the columns (none where the borders collapse).
    fn table_gaps(b: &LBox, n: usize) -> i32 {
        if b.st.collapse || n == 0 {
            return 0;
        }
        round(b.st.spacing.map(|s| s.0).unwrap_or(0.0) * sc()) * (n as i32 + 1)
    }

    /// A table's least and wanted content width (panel px), its captions included.
    fn table_minmax(&mut self, b: &LBox, w: i32) -> (i32, i32) {
        let g = table_grid(b);
        let gaps = Self::table_gaps(b, g.ncols);
        let (mut mn, mut mx) = if b.st.table_fixed && b.st.width.map(|x| x != BoxLen::Auto).unwrap_or(false) {
            // fixed layout: the columns are what the table's width makes them
            (gaps, gaps)
        } else {
            let (cmin, cmax, _, _) = self.table_cols(&g, b, w);
            (cmin.iter().sum::<i32>() + gaps, cmax.iter().sum::<i32>() + gaps)
        };
        for c in g.caps.iter() {
            mn = mn.max(self.min_content(c, w));
        }
        mx = mx.max(mn);
        (mn, mx)
    }

    /// A table's column widths at content width w (panel px). Auto layout: each column at least
    /// its least; past that, toward what it wants in step with how much more it wants; past
    /// every column's want, the rest to the columns no cell sized (or to all). Fixed layout: the
    /// first row's widths, the rest shared alike.
    fn table_widths(&mut self, g: &TGrid, b: &LBox, w: i32, avail: i32) -> Vec<i32> {
        let n = g.ncols;
        if n == 0 {
            return Vec::new();
        }
        if b.st.table_fixed && b.st.width.map(|x| x != BoxLen::Auto).unwrap_or(false) {
            let mut ws: Vec<Option<i32>> = vec![None; n];
            for c in g.cells.iter().filter(|c| c.row == 0) {
                let (inner, _) = edges_of(c.b, w);
                let one = match c.b.st.width {
                    Some(wl @ BoxLen::Px(_)) => {
                        let sw = px(wl, w);
                        Some(if c.b.st.border_box { sw } else { sw + inner })
                    }
                    Some(BoxLen::Pct(p)) => Some(round(w as f64 * p / 100.0) + if c.b.st.border_box { 0 } else { inner }),
                    _ => None,
                };
                if let Some(sw) = one {
                    for (j, part) in share(sw, &vec![1; c.cs]).into_iter().enumerate() {
                        if c.col + j < n {
                            ws[c.col + j] = Some(part);
                        }
                    }
                }
            }
            let set: i32 = ws.iter().map(|x| x.unwrap_or(0)).sum();
            let free: Vec<usize> = (0..n).filter(|&k| ws[k].is_none()).collect();
            let mut out: Vec<i32> = ws.iter().map(|x| x.unwrap_or(0)).collect();
            if !free.is_empty() {
                for (j, part) in share((avail - set).max(0), &vec![1; free.len()]).into_iter().enumerate() {
                    out[free[j]] = part;
                }
            } else if avail > set {
                let base = out.clone();
                for (k, add) in share(avail - set, &base).into_iter().enumerate() {
                    out[k] += add;
                }
            }
            return out;
        }
        let (mut cmin, mut cmax, fixed, pct) = self.table_cols(g, b, w);
        // a percentage: that share of the table, as its wanted width and no more
        let mut sized = fixed.clone();
        for k in 0..n {
            if pct[k].0 > 0.0 && !fixed[k] {
                let want = round(w as f64 * pct[k].0 / 100.0) + pct[k].1;
                cmax[k] = want.max(cmin[k]);
                sized[k] = true;
            }
        }
        for k in 0..n {
            cmin[k] = cmin[k].min(cmax[k]);
        }
        let smin: i32 = cmin.iter().sum();
        let smax: i32 = cmax.iter().sum();
        if avail >= smax {
            let mut out = cmax.clone();
            let free: Vec<usize> = (0..n).filter(|&k| !sized[k]).collect();
            let pick: Vec<usize> = if free.is_empty() { (0..n).collect() } else { free };
            let ws: Vec<i32> = pick.iter().map(|&k| cmax[k]).collect();
            for (j, add) in share(avail - smax, &ws).into_iter().enumerate() {
                out[pick[j]] += add;
            }
            out
        } else if avail > smin {
            let ws: Vec<i32> = (0..n).map(|k| cmax[k] - cmin[k]).collect();
            let mut out = cmin.clone();
            for (k, add) in share(avail - smin, &ws).into_iter().enumerate() {
                out[k] += add;
            }
            out
        } else {
            cmin
        }
    }

    /// A table (display: table) at content width w: its captions, then its grid of cells, each
    /// cell a block as wide as its columns and as tall as its rows, its content where its
    /// vertical-align puts it; the backgrounds of its row group and row behind it. Where the
    /// borders collapse there is no spacing and two borders that meet are drawn once (a cell
    /// overlaps the one before it by the narrower of the two, and the table's own border).
    /// Returns the height.
    fn table(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, w: i32, under: Rgba) -> i32 {
        let g = table_grid(b);
        let collapse = b.st.collapse;
        let (sh, sv) = if collapse { (0, 0) } else { b.st.spacing.map(|s| (round(s.0 * sc()), round(s.1 * sc()))).unwrap_or((0, 0)) };
        let n = g.ncols;
        let nr = g.rows.len();
        let mut h = 0;
        // captions above (caption-side: bottom: below)
        let below = b.st.caption_bottom;
        if !below {
            for c in g.caps.iter() {
                let (ch, _, _) = self.block(cx, c, x, y + h, w, under, 0);
                h += ch;
            }
        }
        // the borders: where two meet, the narrower is drawn over; the table's own edges
        let tb = cell_borders(b);
        let mut ovc = vec![0i32; n.max(1)];
        let mut ovr = vec![0i32; nr.max(1)];
        let (mut ov_l, mut ov_r, mut ov_t, mut ov_b) = (0, 0, 0, 0);
        if collapse && n > 0 {
            // the cell at each slot, for the borders that meet
            let mut at: Vec<Vec<Option<usize>>> = vec![vec![None; n]; nr];
            for (i, c) in g.cells.iter().enumerate() {
                for r in c.row..(c.row + c.rs).min(nr) {
                    for k in c.col..(c.col + c.cs).min(n) {
                        at[r][k] = Some(i);
                    }
                }
            }
            for r in 0..nr {
                for k in 0..n {
                    let Some(i) = at[r][k] else { continue };
                    let bi = cell_borders(g.cells[i].b);
                    if k + 1 < n {
                        if let Some(j) = at[r][k + 1] {
                            if j != i {
                                ovc[k] = ovc[k].max(bi[1].min(cell_borders(g.cells[j].b)[3]));
                            }
                        }
                    }
                    if r + 1 < nr {
                        if let Some(j) = at[r + 1][k] {
                            if j != i {
                                ovr[r] = ovr[r].max(bi[2].min(cell_borders(g.cells[j].b)[0]));
                            }
                        }
                    }
                    if k == 0 {
                        ov_l = ov_l.max(tb[3].min(bi[3]));
                    }
                    if k + 1 == n {
                        ov_r = ov_r.max(tb[1].min(bi[1]));
                    }
                    if r == 0 {
                        ov_t = ov_t.max(tb[0].min(bi[0]));
                    }
                    if r + 1 == nr {
                        ov_b = ov_b.max(tb[2].min(bi[2]));
                    }
                }
            }
        }
        let inner_ov: i32 = if n > 1 { ovc[..n - 1].iter().sum() } else { 0 };
        let avail = w - Self::table_gaps(b, n) + if collapse { ov_l + ov_r + inner_ov } else { 0 };
        let widths = self.table_widths(&g, b, w, avail);
        let mut colx = vec![0i32; n + 1];
        colx[0] = if collapse { -ov_l } else { sh };
        for k in 0..n {
            colx[k + 1] = colx[k] + widths[k] + if collapse { -ovc[k] } else { sh };
        }
        let span_w = |c: &TCell| -> i32 {
            let last = (c.col + c.cs).min(n) - 1;
            colx[last] + widths[last] - colx[c.col]
        };
        // the rows' heights: their tallest cell (a cell over several rows adds to the last)
        let mut rh = vec![0i32; nr];
        for (r, (row, _)) in g.rows.iter().enumerate() {
            if let Some(rb) = row {
                if let Some(BoxLen::Px(hh)) = rb.st.height {
                    rh[r] = round(hh * sc());
                }
            }
        }
        let draw0 = cx.draw;
        cx.draw = false;
        let mut cell_h = vec![0i32; g.cells.len()];
        for (i, c) in g.cells.iter().enumerate() {
            // remembered by the cell's own number (never its address: see LBox::id)
            let key = (c.b.id, span_w(c));
            let ch = match self.cellh.get(&key).copied().filter(|_| c.b.id != 0) {
                Some(got) => got,
                None => {
                    self.flex_w = Some(span_w(c));
                    let watch = std::mem::replace(&mut self.base_on, false);
                    let (got, _, _) = self.block(cx, c.b, 0, 0, span_w(c), under, 0);
                    self.base_on = watch;
                    if c.b.id != 0 {
                        self.cellh.insert(key, got);
                    }
                    got
                }
            };
            cell_h[i] = ch;
            if c.rs == 1 {
                rh[c.row] = rh[c.row].max(ch);
            }
        }
        cx.draw = draw0;
        for (i, c) in g.cells.iter().enumerate() {
            if c.rs > 1 {
                let last = (c.row + c.rs).min(nr) - 1;
                let have: i32 = (c.row..=last).map(|r| rh[r]).sum::<i32>() + (c.row..last).map(|r| if collapse { -ovr[r] } else { sv }).sum::<i32>();
                if cell_h[i] > have {
                    rh[last] += cell_h[i] - have;
                }
            }
        }
        let mut ry = vec![0i32; nr + 1];
        ry[0] = if collapse { -ov_t } else { sv };
        for r in 0..nr {
            ry[r + 1] = ry[r] + rh[r] + if collapse { -ovr[r] } else { sv };
        }
        let gy = y + h;
        let grid_h = if nr == 0 { 0 } else if collapse { ry[nr] - ov_b } else { ry[nr] };
        if cx.draw {
            for c in g.cells.iter() {
                let (row, group) = g.rows[c.row];
                let cxp = x + colx[c.col];
                let cyp = gy + ry[c.row];
                let last = (c.row + c.rs).min(nr) - 1;
                let ch = ry[last] + rh[last] - ry[c.row];
                let cw = span_w(c);
                // the row group's background, then the row's, behind the cell
                let mut cu = under;
                for part in [group, row].iter().flatten() {
                    if let Some(bgc) = part.st.bg {
                        cx.cv.fill(cxp, cyp - cx.scroll, cw, ch, pack(bgc, cu));
                        cu = over(bgc, cu);
                    }
                }
                self.fix_h = Some(ch);
                self.flex_w = Some(cw);
                self.block(cx, c.b, cxp, cyp, cw, cu, 0);
            }
            // the rows and groups themselves: where they are, for taps and the page's scripts
            let left = x + colx[0];
            let right = if n > 0 { x + colx[n - 1] + widths[n - 1] } else { left };
            let mut seen_groups: Vec<*const LBox> = Vec::new();
            for (r, (row, group)) in g.rows.iter().enumerate() {
                if let Some(rb) = row {
                    self.row_box(cx, rb, left, gy + ry[r], right - left, rh[r]);
                }
                if let Some(gb) = group {
                    let key = *gb as *const LBox;
                    if seen_groups.contains(&key) {
                        continue;
                    }
                    seen_groups.push(key);
                    let last = (r..nr).take_while(|&q| g.rows[q].1.map(|x| std::ptr::eq(x, *gb)).unwrap_or(false)).last().unwrap_or(r);
                    self.row_box(cx, gb, left, gy + ry[r], right - left, ry[last] + rh[last] - ry[r]);
                }
            }
        }
        h += grid_h.max(0);
        if below {
            for c in g.caps.iter() {
                let (ch, _, _) = self.block(cx, c, x, y + h, w, under, 0);
                h += ch;
            }
        }
        h
    }

    /// A table row or row group laid out by its table: noted where it is (the layout check,
    /// the page's scripts) and made tappable when it has an action.
    fn row_box(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, w: i32, h: i32) {
        box_line(b, x, y, w, h);
        if self.geom_mode != 0 {
            if let Some(j) = jid_of(b) {
                self.geom.rects.extend_from_slice(&[j, x, y - cx.scroll, w, h, if self.geom_mode == 2 { 1 } else { 0 }]);
            }
        }
        if b.st.inert {
            return;
        }
        if let Some(h3) = b.attr("data-h3") {
            if !h3.is_empty() && !h3.contains("\"t\":\"form\"") {
                self.h3.push((x, y - cx.scroll, w, h, h3.to_string(), box_label(b)));
            }
        } else if let Some(j) = b.attr("data-j") {
            if !j.is_empty() && j.bytes().all(|c| c.is_ascii_digit()) {
                self.h3.push((x, y - cx.scroll, w, h, format!("{{\"js\":\"{}\"}}", j), String::new()));
            }
        }
    }

    /// (cbw: its cell's or column's width, which its percentages are of, and its own when that is
    /// not the same)
    fn block_item(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, (cbw, iw): (i32, i32), under: Rgba, min_box_h: i32) -> (i32, i32, i32) {
        if iw != cbw {
            self.flex_w = Some(iw);
        }
        self.block(cx, b, x, y, cbw, under, min_box_h)
    }

    /// A flex container's items. Returns the height.
    #[allow(clippy::too_many_arguments)]
    fn flex(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, w: i32, under: Rgba, kid_h: Option<i32>, rem: i64) -> i32 {
        let st = &b.st;
        // lines and a column's boxes go down the page exactly (64ths of a px)
        let gap_r64 = (st.row_gap.or(st.gap).unwrap_or(0.0) * sc() * 64.0) as i64;
        // the box's own inner height when it is taller than its line (block() says so for the
        // pass that draws): a one-line row is then that tall, so its items stretch or centre in it;
        // wrapped lines share it by align-content
        let cross = self.cross_hint.take();
        let column = st.flex_direction.starts_with("column");
        let wrap = st.flex_wrap.starts_with("wrap");
        let gap_r = round(st.row_gap.or(st.gap).unwrap_or(0.0) * sc());
        // items: element children each on their own (blocks since the tree was built); loose text
        // grouped in boxes of the layout's own. Only the text is copied: a row in a row in a row
        // copied its whole inside at every level
        let mut own_boxes: Vec<LBox> = Vec::new();
        let mut plan: Vec<(bool, usize)> = Vec::new(); // (one of the layout's own, where it is)
        let mut pending: Vec<LBox> = Vec::new();
        for (ki, k) in b.kids.iter().enumerate() {
            if out_of_flow(k) {
                self.static_pos.insert(uid(k), (x, y));
                continue;
            }
            if let Some(t) = &k.text {
                if t.trim().is_empty() {
                    continue;
                }
                pending.push(clone_box(k));
                continue;
            }
            if !pending.is_empty() {
                own_boxes.push(anon_box(b, std::mem::take(&mut pending)));
                plan.push((true, own_boxes.len() - 1));
            }
            if k.inline {
                let mut kb = clone_box(k);
                kb.inline = false;
                own_boxes.push(kb);
                plan.push((true, own_boxes.len() - 1));
            } else {
                plan.push((false, ki));
            }
        }
        if !pending.is_empty() {
            own_boxes.push(anon_box(b, pending));
            plan.push((true, own_boxes.len() - 1));
        }
        if plan.is_empty() {
            return 0;
        }
        let owned: Vec<&LBox> = plan.iter().map(|&(own, i)| if own { &own_boxes[i] } else { &b.kids[i] }).collect();
        let mut items: Vec<usize> = (0..owned.len()).collect(); // indices into owned
        // laid out in their order (lowest first; the page's order among equals; loose text 0)
        items.sort_by_key(|&i| if owned[i].tag.is_some() { owned[i].st.order } else { 0 });
        let align = st.align_items.clone().unwrap_or_else(|| "stretch".to_string());
        let justify = st.justify.clone().unwrap_or_else(|| "flex-start".to_string());
        if column {
            let place = |lay: &mut Layout, it: &LBox| {
                let a = it.st.align_self.clone().unwrap_or_else(|| align.clone());
                let iw = if a == "stretch" || a == "normal" { w } else { lay.fit_in(it, w, w) };
                let ix = x + if a == "center" { (w - iw) / 2 } else if a == "flex-end" || a == "end" || a == "right" { w - iw } else { 0 };
                (ix, iw)
            };
            // a column whose own height is known (set, or given by the box around it): what its
            // items leave of it goes to those that grow, by their flex-grow (a panel's title
            // strip keeps its height, the frame or list under it takes the rest)
            let grows: Vec<f64> = items.iter().map(|&oi| owned[oi].st.grow.unwrap_or(0.0).max(0.0)).collect();
            let mut least: Vec<i32> = vec![0; items.len()];
            if let Some(inner) = kid_h.filter(|_| grows.iter().any(|g| *g > 0.0)) {
                let draw0 = cx.draw;
                cx.draw = false;
                let mut boxes: Vec<i32> = Vec::new();
                let mut used = 0;
                for (i, &oi) in items.iter().enumerate() {
                    let it = &owned[oi];
                    let (ix, iw) = place(self, it);
                    let (kh, mt, mb) = self.block_item(cx, it, ix, y + used, (w, iw), under, 0);
                    boxes.push((kh - mt - mb).max(0));
                    used += kh + if i < items.len() - 1 { gap_r } else { 0 };
                }
                cx.draw = draw0;
                let free = inner - used;
                let tg: f64 = grows.iter().sum();
                if free > 0 && tg > 0.0 {
                    let mut given = 0;
                    let last = (0..items.len()).rev().find(|&i| grows[i] > 0.0).unwrap_or(0);
                    for i in 0..items.len() {
                        if grows[i] <= 0.0 {
                            continue;
                        }
                        let add = if i == last { free - given } else { (free as f64 * grows[i] / tg) as i32 };
                        given += add;
                        least[i] = boxes[i] + add;
                    }
                }
            }
            let mut acc: i64 = rem;
            for (i, &oi) in items.iter().enumerate() {
                let it = &owned[oi];
                let (ix, iw) = place(self, it);
                let at = r64(acc);
                self.yf = acc - at as i64 * 64;
                self.block_item(cx, it, ix, y + at, (w, iw), under, least[i]);
                acc += self.ex.0 + if i < items.len() - 1 { gap_r64 } else { 0 };
            }
            self.fex = Some(acc - rem);
            return r64(acc);
        }
        // along the row everything is exact (64ths of a px) and each box is where its exact edges
        // round to, as a browser lays a row out: a strip of 33 tabs, each with 18px of padding a
        // side (23.4 on the panel), keeps to a browser's sums instead of losing a little at
        // every tab. Each item's flex base size: its basis, else its content at its widest (what
        // the line takes off it is in proportion to this: a long line beside a short title gives
        // up most of what is missing, as in a browser); and its whole px, what its content needs
        let gap_c64 = (st.gap.unwrap_or(0.0) * sc() * 64.0) as i64;
        let w64 = w as i64 * 64;
        let mut bases: Vec<i64> = Vec::new();
        let mut wholes: Vec<i32> = Vec::new();
        let mut approx: Vec<bool> = Vec::new();
        for &oi in items.iter() {
            let it = &owned[oi];
            if let Some(bs) = it.st.basis {
                let (inner, outer) = edges64_of(it, w);
                let bv = px64(bs, w);
                // a border-box item's basis already counts its padding and border (two cards
                // of 50% then sit side by side; with the padding added on top they did not fit)
                let v = (if it.st.border_box { bv.max(inner) } else { bv + inner }) + outer;
                bases.push(v);
                wholes.push(0);
                approx.push(false);
            } else {
                let (v, whole, exact) = self.intrinsic64(it, w);
                bases.push(v);
                wholes.push(whole);
                approx.push(!exact);
            }
        }
        // each item's size before its line is shared out: its basis, held to its max-width, never
        // less than its least width (its min-width, or its longest unbreakable piece): a flex: 1
        // field with a min-width of 160px takes 160px on its line, as in a browser. An item at
        // its widest content is never under its least (the least is in whole px, up to one over)
        let mut floors: Vec<i64> = Vec::new();
        let mut mosts: Vec<i64> = Vec::new();
        for (i, &oi) in items.iter().enumerate() {
            let f = self.flex_floor64(&owned[oi], w);
            let own = owned[oi].st.basis.is_none() && self.least_said64(&owned[oi], w).is_none();
            floors.push(if own { f.min(bases[i]) } else { f });
            mosts.push(self.hold_most64(&owned[oi], i64::MAX, w));
        }
        let hyp: Vec<i64> = (0..items.len()).map(|i| bases[i].min(mosts[i]).max(floors[i])).collect();
        let mut lines: Vec<Vec<usize>> = Vec::new();
        let mut cur: Vec<usize> = Vec::new();
        // a line is full when its exact sum could not fit (the row's own width is whole px: half
        // a px to spare, and half a px more for each box whose size is whole px, up to half a px
        // from its exact size; a gap of 8 px is 10.41 on the panel, not 10)
        let mut used: i64 = 0;
        let mut loose: i64 = 0;
        for i in 0..items.len() {
            let mut need = hyp[i] + if !cur.is_empty() { gap_c64 } else { 0 };
            if wrap && !cur.is_empty() && used + need > w64 + 32 * (loose + approx[i] as i64 + 1) {
                lines.push(std::mem::take(&mut cur));
                used = 0;
                loose = 0;
                need = hyp[i];
            }
            cur.push(i);
            used += need;
            loose += approx[i] as i64;
        }
        lines.push(cur);
        let nlines = lines.len();
        // each line measured first (where its boxes go along it and how wide, their heights, its
        // own height), then the lines placed: a wrapping row taller than its lines shares out
        // what is left
        struct Line {
            xs: Vec<i32>,
            ws: Vec<i32>,
            reach: i32,
            heights: Vec<i32>,
            bases: Vec<i32>,
            aligns: Vec<String>,
            low: Option<i32>,
            line_h: i32,
            line_h64: i64,
        }
        let mut done: Vec<Line> = Vec::new();
        for line in lines.iter() {
            let n = line.len() as i64;
            let gaps = gap_c64 * (n - 1);
            let hs: Vec<i64> = line.iter().map(|&i| hyp[i]).collect();
            // room to spare: the items grow from their basis by their share of it (an item that
            // does not grow keeps its size); none: they shrink by weight (their basis inside its
            // padding times their flex-shrink). One that would end outside what it may be (over its max-width, under
            // its min-width or its longest unbreakable piece) is held there and the rest share
            // again, as a browser resolves it (CSS Flexbox 9.7): two flex: 1 boxes split the line
            // evenly, a long word still fits its box, a card with a max-width leaves the rest
            let growing = hs.iter().sum::<i64>() + gaps <= w64;
            let factor: Vec<f64> = line.iter().map(|&i| if growing { owned[items[i]].st.grow.unwrap_or(0.0) } else { owned[items[i]].st.shrink.unwrap_or(1.0) }).collect();
            let mut held: Vec<bool> = line.iter().enumerate().map(|(k, &i)| factor[k] <= 0.0 || if growing { bases[i] > hs[k] } else { bases[i] < hs[k] }).collect();
            let mut sizes: Vec<i64> = line.iter().enumerate().map(|(k, &i)| if held[k] { hs[k] } else { bases[i] }).collect();
            let first = w64 - gaps - sizes.iter().sum::<i64>();
            let own: Vec<f64> = line
                .iter()
                .map(|&i| {
                    let (inner, outer) = edges64_of(&owned[items[i]], w);
                    (bases[i] - inner - outer).max(0) as f64
                })
                .collect();
            loop {
                let open: Vec<usize> = (0..line.len()).filter(|&k| !held[k]).collect();
                let tf: f64 = open.iter().map(|&k| factor[k]).sum();
                let weights: Vec<f64> = (0..line.len()).map(|k| if held[k] { 0.0 } else if growing { factor[k] } else { factor[k] * own[k] }).collect();
                let tw: f64 = weights.iter().sum();
                if tw <= 0.0 {
                    break;
                }
                let mut room = w64 - gaps - sizes.iter().sum::<i64>();
                if tf < 1.0 {
                    // factors that come to less than one take that much of the room
                    let part = (first as f64 * tf) as i64;
                    if part.abs() < room.abs() {
                        room = part;
                    }
                }
                let mut add: Vec<i64> = weights.iter().map(|wt| (room as f64 * wt / tw) as i64).collect();
                if growing && !held[line.len() - 1] {
                    let spent: i64 = add.iter().sum();
                    add[line.len() - 1] += room - spent;
                }
                let target: Vec<i64> = (0..line.len()).map(|k| sizes[k] + add[k]).collect();
                let lo: Vec<i64> = line.iter().map(|&i| if growing { hyp[i].min(floors[i].max(bases[i].min(mosts[i]))) } else { floors[i].min(hyp[i]) }).collect();
                let low: Vec<usize> = open.iter().copied().filter(|&k| target[k] < lo[k]).collect();
                let high: Vec<usize> = open.iter().copied().filter(|&k| target[k] > mosts[line[k]].max(lo[k])).collect();
                if low.is_empty() && high.is_empty() {
                    sizes = target.iter().map(|v| (*v).max(0)).collect();
                    break;
                }
                let over: i64 = low.iter().map(|&k| lo[k] - target[k]).sum::<i64>() - high.iter().map(|&k| target[k] - mosts[line[k]].max(lo[k])).sum::<i64>();
                if over >= 0 {
                    for k in low {
                        sizes[k] = lo[k];
                        held[k] = true;
                    }
                }
                if over <= 0 {
                    for k in high {
                        sizes[k] = mosts[line[k]].max(lo[k]);
                        held[k] = true;
                    }
                }
                if over == 0 {
                    for &k in open.iter().filter(|&&k| !held[k]) {
                        sizes[k] = target[k];
                    }
                    break;
                }
            }
            // boxes that cannot shrink enough run past the line: what is missing is negative room,
            // so a centred line runs past both its ends alike
            let free = w64 - sizes.iter().sum::<i64>() - gaps;
            let free = if growing { free.max(0) } else { free };
            // with no room left a line centred, or at the end, stays so (running past its start
            // as well, as in a browser: a centred row of boxes wider than its panel stays centred);
            // spread out, it starts at the start (space-between) or is centred
            let (mut lead, mut between) = (0i64, gap_c64);
            match justify.as_str() {
                "center" => lead = free / 2,
                "flex-end" | "end" | "right" => lead = free,
                "space-between" if n > 1 && free > 0 => between = gap_c64 + free / (n - 1),
                "space-around" | "space-evenly" if free <= 0 => lead = free / 2,
                "space-around" => {
                    lead = free / (2 * n);
                    between = gap_c64 + free / n;
                }
                "space-evenly" => {
                    lead = free / (n + 1);
                    between = gap_c64 + free / (n + 1);
                }
                _ => {}
            }
            // auto margins take the line's free space before justify-content does: margin-left:
            // auto pushes a box, and what follows it, to the far end
            let mut before: Vec<i64> = vec![0; line.len()];
            let mut after: Vec<i64> = vec![0; line.len()];
            let mut autos: Vec<(u8, usize)> = Vec::new();
            for (k, &i) in line.iter().enumerate() {
                let m4 = &owned[items[i]].st.margin4;
                if m4[3] == BoxLen::Auto {
                    autos.push((0, k));
                }
                if m4[1] == BoxLen::Auto {
                    autos.push((1, k));
                }
            }
            if !autos.is_empty() && free > 0 {
                lead = 0;
                between = gap_c64;
                let share = free / autos.len() as i64;
                for (side, k) in autos.iter() {
                    if *side == 0 {
                        before[*k] += share;
                    } else {
                        after[*k] += share;
                    }
                }
            }
            // each box where its exact edges round to; one at its widest content or wider is
            // never narrower than that content needs in whole px (its words would wrap)
            let mut xs: Vec<i32> = Vec::new();
            let mut ws: Vec<i32> = Vec::new();
            let mut at = lead;
            for (k, &i) in line.iter().enumerate() {
                at += before[k];
                let x0 = r64(at);
                let mut wk = r64(at + sizes[k]) - x0;
                if sizes[k] >= bases[i] {
                    wk = wk.max(wholes[i]);
                }
                xs.push(x0);
                ws.push(wk);
                at += sizes[k] + after[k] + if k + 1 < line.len() { between } else { 0 };
            }
            let reach = r64(at);
            // named only when the line squeezed its boxes below their own sizes (a strip of tabs
            // at their natural widths, scrolling sideways, is not squeezed)
            let shrunk = line.iter().enumerate().any(|(k, &i)| sizes[k] < bases[i]);
            if cx.draw && shrunk && line.len() >= 4 && ws.iter().all(|&z| z < 100) {
                note_squeeze(format!(
                    "{} boxes side by side at {} px in {} (display flex, flex-direction {}, flex-wrap {}, {} items)",
                    line.len(), ws.iter().sum::<i32>() / (line.len() as i32).max(1), ident(b), b.st.flex_direction, b.st.flex_wrap, items.len()
                ));
            }
            let draw0 = cx.draw;
            cx.draw = false;
            let mut heights: Vec<i32> = Vec::new();
            let mut heights64: Vec<i64> = Vec::new();
            // each box measured at the top of nowhere, the first line laid out in it saying
            // where its baseline is: boxes set on a baseline share the lowest of theirs
            let watch = (std::mem::replace(&mut self.base_on, true), self.base.take());
            let watch64 = self.base64.take();
            let mut bases: Vec<i32> = Vec::new();
            for (k, &i) in line.iter().enumerate() {
                self.flex_w = Some(ws[k]);
                self.base = None;
                let (kh, _, kmb) = self.block(cx, &owned[items[i]], 0, 0, w, under, 0);
                heights.push(kh);
                heights64.push(self.ex.0);
                // a box with no line of its own stands on its foot
                bases.push(self.base.take().unwrap_or(kh - kmb));
            }
            if let (Some(c), true) = (cross, nlines == 1) {
                // a percentage height is of the row's own height: measured again against it
                for (k, &i) in line.iter().enumerate() {
                    if matches!(owned[items[i]].st.height, Some(BoxLen::Pct(_))) {
                        self.flex_w = Some(ws[k]);
                        self.pct_h = Some(c);
                        self.base = None;
                        let (kh, _, kmb) = self.block(cx, &owned[items[i]], 0, 0, w, under, 0);
                        heights[k] = kh;
                        heights64[k] = self.ex.0;
                        bases[k] = self.base.take().unwrap_or(kh - kmb);
                    }
                }
            }
            self.base_on = watch.0;
            self.base = watch.1;
            self.base64 = watch64;
            let aligns: Vec<String> = line.iter().map(|&i| owned[items[i]].st.align_self.clone().unwrap_or_else(|| align.clone())).collect();
            let on_base = |a: &str| a == "baseline" || a == "first baseline";
            let low = (0..line.len()).filter(|&k| on_base(&aligns[k])).map(|k| bases[k]).max();
            let mut line_h = heights.iter().copied().max().unwrap_or(0);
            // the line's exact height: its tallest box's, unless boxes on a baseline or the row's
            // own height make it taller
            let mut line_h64 = heights64.iter().copied().max().unwrap_or(0);
            if let Some(lb) = low {
                // a box moved down to the shared baseline may reach under the tallest box
                for k in 0..line.len() {
                    if on_base(&aligns[k]) {
                        line_h = line_h.max(lb - bases[k] + heights[k]);
                    }
                }
            }
            if line_h > heights.iter().copied().max().unwrap_or(0) {
                line_h64 = line_h as i64 * 64;
            }
            if let (Some(c), true) = (cross, nlines == 1 && !wrap) {
                // a one-line row's line is as tall as the row, whatever its boxes: one taller
                // than the row runs past it (a 44px button centred on a 28px bar stands out
                // above and below it alike, as in a browser)
                line_h = c;
                line_h64 = c as i64 * 64;
            }
            cx.draw = draw0;
            done.push(Line { xs, ws, reach, heights, bases, aligns, low, line_h, line_h64 });
        }
        // a wrapping row taller than its lines (its height set, or stretched by the box around
        // it): what is left goes to its lines by align-content; normal (stretch) makes each line
        // taller by an even share, its boxes stretched or centred in it as in a browser (a narrow
        // toolbar beside a tall panel spreads its wrapped buttons down the panel)
        let (mut lead64, mut between64) = (0i64, 0i64);
        if let (Some(c), true) = (cross, wrap) {
            let n = nlines as i64;
            let free = c as i64 * 64 - done.iter().map(|l| l.line_h64).sum::<i64>() - gap_r64 * (n - 1);
            let ac = st.align_content.as_deref().unwrap_or("normal");
            match ac {
                "flex-start" | "start" | "baseline" | "first baseline" | "last baseline" => {}
                "flex-end" | "end" => lead64 = free,
                "center" => lead64 = free / 2,
                "space-between" => {
                    if free > 0 && n > 1 {
                        between64 = free / (n - 1);
                    }
                }
                "space-around" | "space-evenly" => {
                    // with no room left, centred
                    let parts = if ac == "space-evenly" { (n + 1, n + 1) } else { (2 * n, n) };
                    if free > 0 {
                        lead64 = free / parts.0;
                        between64 = free / parts.1;
                    } else {
                        lead64 = free / 2;
                    }
                }
                _ => {
                    if free > 0 {
                        for l in done.iter_mut() {
                            l.line_h64 += free / n;
                            l.line_h = l.line_h.max(r64(l.line_h64));
                        }
                    }
                }
            }
        }
        // each line where its exact top rounds to
        let mut acc: i64 = rem + lead64;
        for (li, (line, l)) in lines.iter().zip(done.iter()).enumerate() {
            let (heights, bases, aligns, low, line_h, line_h64) = (&l.heights, &l.bases, &l.aligns, l.low, l.line_h, l.line_h64);
            let on_base = |a: &str| a == "baseline" || a == "first baseline";
            let at = r64(acc);
            // as tall as it comes to where it is
            let line_hs = r64(acc + line_h64) - at;
            if li == 0 && self.base_on && self.base.is_none() {
                // this row is itself inside a box being measured for a baseline: its first
                // line's is its baseline-set boxes' shared one, else its first box's
                self.base = Some(y + at + match low {
                    Some(lb) => lb,
                    None => {
                        let d0 = if aligns[0] == "center" { (line_h - heights[0]) / 2 } else if aligns[0] == "flex-end" || aligns[0] == "end" { line_h - heights[0] } else { 0 };
                        d0 + bases[0]
                    }
                });
            }
            for (k, &i) in line.iter().enumerate() {
                let ix = x + l.xs[k];
                let it = &owned[items[i]];
                let a = aligns[k].clone();
                let dy = if a == "center" {
                    (line_h - heights[k]) / 2
                } else if a == "flex-end" || a == "end" {
                    line_h - heights[k]
                } else if on_base(&a) {
                    low.unwrap_or(bases[k]) - bases[k]
                } else {
                    0
                };
                let stretch = if (a == "stretch" || a == "normal") && it.st.height.is_none() { line_hs.max(line_h) } else { 0 };
                if cx.draw {
                    let min_h = if stretch > 0 { (stretch - vmargins(it, w)).max(0) } else { 0 };
                    self.flex_w = Some(l.ws[k]);
                    self.pct_h = if nlines == 1 { cross } else { None };
                    self.yf = acc - at as i64 * 64;
                    self.block(cx, it, ix, y + at + dy, w, under, min_h);
                }
            }
            acc += line_h64 + if li < nlines - 1 { gap_r64 + between64 } else { 0 };
        }
        // for a scroller that settles on its items (scroll-snap): its first such item along the
        // row (where, how wide, which edge) and how far the row's items reach
        let mut first: Option<(i32, i32, u8)> = None;
        let mut reach = 0;
        for (line, l) in lines.iter().zip(done.iter()) {
            for (k, &i) in line.iter().enumerate() {
                let al = owned[items[i]].st.snap_al;
                if first.is_none() && al != 0 {
                    first = Some((l.xs[k], l.ws[k], al));
                }
            }
            reach = reach.max(l.reach);
        }
        self.row_ext = first.map(|(fx, fw, al)| (fx, fw, al, reach));
        self.fex = Some(acc - rem);
        r64(acc)
    }

    /// The children of a block: blocks stacked (adjacent margins collapsed), inline content
    /// as wrapped text, atomic boxes in lines of their own. Returns the content height.
    fn content(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, w: i32, under: Rgba, measure: bool) -> i32 {
        let draw0 = cx.draw;
        let kid_h = self.kid_h.take();
        let rem = std::mem::take(&mut self.yf);
        if measure {
            cx.draw = false;
        }
        let (r, tail, exact) = self.content_inner(cx, b, x, y, w, under, kid_h, rem);
        self.last_mb = tail;
        // exact (64ths of a px): what a block's flow summed, else the whole pixels laid out
        self.cex = exact.unwrap_or((r as i64 * 64, tail as i64 * 64));
        cx.draw = draw0;
        r
    }

    /// (content height, the bottom margin of the last block child: the margin below the content,
    /// and both exactly (64ths of a px) when a flow, a flex box or a grid summed them). rem: how
    /// far past y the content's exact top is.
    #[allow(clippy::type_complexity)]
    fn content_inner(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, w: i32, under: Rgba, kid_h: Option<i32>, rem: i64) -> (i32, i32, Option<(i64, i64)>) {
        let absorb = std::mem::take(&mut self.absorb);
        if b.tag_in(&["input", "select", "textarea"]) {
            return (self.control(cx, b, x, y, w, under), 0, None);
        }
        if b.tag_is("canvas") {
            return (self.canvas_box(cx, b, x, y, w, kid_h), 0, None);
        }
        if b.tag_is("audio") {
            let (h, h64) = self.audio_box(cx, b, x, y, w, kid_h, rem);
            return (h, 0, Some((h64, 0)));
        }
        if b.tag_in(&["img", "svg"]) {
            return (self.pictured(cx, b, x, y, w, under, kid_h), 0, None);
        }
        let disp = b.st.display.clone().unwrap_or_default();
        if disp.ends_with("flex") {
            self.fex = None;
            let h = self.flex(cx, b, x, y, w, under, kid_h, rem);
            return (h, 0, self.fex.take().map(|v| (v, 0)));
        }
        if disp.ends_with("grid") {
            self.fex = None;
            let h = self.grid(cx, b, x, y, w, under, kid_h, rem);
            return (h, 0, self.fex.take().map(|v| (v, 0)));
        }
        if disp == "table" {
            return (self.table(cx, b, x, y, w, under), 0, None);
        }
        // where the content has got to down the page, exactly (64ths of a px past y): each child
        // set where its exact top rounds to
        let mut acc: i64 = rem;
        // the first block child's top margin met with this box's own: it is already above the
        // box, so the child sits at the top of the content
        let mut prev64: i64 = if absorb { i64::MAX } else { 0 };
        let mut pending: Vec<&LBox> = Vec::new();
        // the items of a list are numbered from its start (or an item's own value)
        let mut li_n: i64 = if b.tag_is("ol") { b.attr("start").and_then(|v| v.trim().parse::<i64>().ok()).map(|v| v - 1).unwrap_or(0) } else { 0 };
        let n = b.kids.len();
        for ki in 0..=n {
            let k = b.kids.get(ki);
            if let Some(kb) = k {
                if out_of_flow(kb) {
                    // where it would have sat: its place when it gives no top, left, right or bottom
                    self.static_pos.insert(uid(kb), (x, y + r64(acc)));
                    continue;
                }
                if kb.inline {
                    pending.push(kb);
                    continue;
                }
            }
            if !pending.is_empty() {
                let items = std::mem::take(&mut pending);
                let at = r64(acc);
                acc += self.flush_inline(cx, b, &items, x, y + at, w, under, &mut prev64, acc - at as i64 * 64);
            }
            if let Some(kb) = k {
                let mt64 = eff_mt64(kb);
                if kb.tag_is("li") {
                    li_n = kb.attr("value").and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(li_n + 1);
                    self.li_num = li_n;
                }
                self.pct_h = kid_h;
                self.flow_kid = true;
                let top = acc - prev64.min(mt64);
                let at = r64(top);
                self.yf = top - at as i64 * 64;
                let (kh, kmt, kmb) = self.block(cx, kb, x, y + at, w, under, 0);
                let (k64, kmt64, kmb64) = self.ex;
                if prev64 != i64::MAX && kh - kmt - kmb == 0 && collapses_through(kb) {
                    // an empty block: its margins meet the ones before and after it, as a
                    // browser's do (the space is the largest of them, not their sum)
                    let m = prev64.max(kmt64).max(kmb64);
                    acc += m - prev64;
                    prev64 = m;
                    continue;
                }
                acc = top + k64;
                prev64 = kmb64;
            }
        }
        let tail64 = if prev64 == i64::MAX { 0 } else { prev64 };
        (r64(acc), r64(tail64), Some((acc - rem, tail64)))
    }

    /// Inline content between blocks: texts as wrapped runs, atomic boxes on lines of their
    /// own (a label around its field opens up so the field takes its place).
    /// Each part of a run of inline content with the width it wants on one line: an atom part
    /// its boxes a space apart, a text part its text unwrapped. Text that is only white space is
    /// no part.
    /// An atomic inline box measured at its width: (its outer height, its baseline px under its
    /// margin-box top) as Chromium takes it (measured there, 2026-11-24): a field or a select,
    /// its line of text; an inline flex or grid box, its first line; a button or an inline
    /// block, its last line, or its bottom margin edge when it has none or clips what is inside
    /// it (a text area does); a checkbox, a radio button or a slider, the bottom of its border
    /// (its margin hangs below the line's baseline); a picture or a canvas, its bottom margin edge.
    /// (its outer height px, the same exactly and its baseline under its margin-box top, both in
    /// 64ths of a px: a line it stands on is as tall as the browser makes it)
    fn atom_metrics(&mut self, cx: &mut Ctx, it: &LBox, sz: i32, w: i32, under: Rgba) -> (i32, i64, i64) {
        let draw0 = cx.draw;
        cx.draw = false;
        let watch = (std::mem::replace(&mut self.base_on, true), self.base.take(), std::mem::replace(&mut self.last_on, true), self.last.take());
        let watch64 = (self.base64.take(), self.last64.take());
        self.flex_w = Some(sz);
        let (h, _, _) = self.block(cx, it, 0, 0, w, under, 0);
        let (h64, _, mb64) = self.ex;
        let (first, last) = (self.base.take(), self.last.take());
        let (first64, last64) = (self.base64.take(), self.last64.take());
        (self.base64, self.last64) = watch64;
        self.base_on = watch.0;
        self.base = watch.1;
        self.last_on = watch.2;
        self.last = watch.3;
        cx.draw = draw0;
        let typ = it.attr("type").map(|t| t.to_ascii_lowercase()).unwrap_or_default();
        let picture = it.tag_in(&["img", "svg", "canvas", "video", "audio", "iframe", "object", "embed"]);
        let mark = it.tag_is("input") && matches!(typ.as_str(), "checkbox" | "radio" | "range" | "color" | "image");
        let disp = disp_of(it);
        let first_line = it.tag_in(&["input", "select"]) || disp.ends_with("flex") || disp.ends_with("grid") || disp.ends_with("table");
        let clips = it.st.ovx.is_some() || it.st.ovy.is_some() || it.tag_is("textarea");
        // a line's baseline exactly when a line of text set it (and nothing moved it since)
        let line = |v: Option<i32>, e: Option<i64>| match (v, e) {
            (Some(p), Some(e)) if crate::text::round64(e) == p => e,
            (Some(p), _) => p as i64 * 64,
            _ => h64,
        };
        let b = if picture {
            h64
        } else if mark {
            h64 - mb64.max(0)
        } else if first_line {
            line(first, first64)
        } else if clips {
            h64
        } else {
            line(last, last64)
        };
        (h, h64, b.clamp(0, h64.max(0)))
    }

    /// A box's vertical-align among words: (view::VA_*, how far a length raises it, px).
    fn atom_va(it: &LBox) -> (i32, i32) {
        let va = it.st.valign.as_deref().unwrap_or("baseline").trim().to_ascii_lowercase();
        match va.as_str() {
            "middle" => (view::VA_MIDDLE as i32, 0),
            "top" => (view::VA_TOP as i32, 0),
            "bottom" => (view::VA_BOTTOM as i32, 0),
            "text-top" => (view::VA_TEXT_TOP as i32, 0),
            "text-bottom" => (view::VA_TEXT_BOTTOM as i32, 0),
            v => {
                // a length raises the box (a negative one lowers it): px or em (the box's own)
                let num = |t: &str| t.trim().parse::<f64>().ok().filter(|n| n.is_finite());
                let up = if let Some(e) = v.strip_suffix("em").and_then(num) {
                    e * it.st.font_size
                } else if let Some(p) = v.strip_suffix("px").and_then(num) {
                    p
                } else {
                    0.0
                };
                (view::VA_BASELINE as i32, round(up * sc()))
            }
        }
    }

    /// The runs of a run of inline content with its atomic boxes among the words, each one a run
    /// of its own (view::OBJ) as wide as it wants (at most the line), white space collapsed
    /// across them all; and the boxes with their widths. Heights and baselines are filled in
    /// by inline_flow, which lays the boxes out.
    fn flow_runs<'a>(&mut self, b: &LBox, pieces: &[Piece<'a>], w: i32) -> (Vec<Run>, Vec<(&'a LBox, i32)>) {
        let mut runs: Vec<Run> = Vec::new();
        let mut boxes: Vec<(&'a LBox, i32)> = Vec::new();
        for (p, tgt, see, deco) in pieces.iter() {
            if p.atomic {
                // as wide as its content at its widest within the line, never under its least; its
                // least where that is what is asked
                let sz = if self.least {
                    self.min_content(p, w).max(0)
                } else if self.inside > 0 {
                    self.intrinsic(p, w).max(0)
                } else {
                    self.fit_in(p, w, w)
                };
                let (va, _) = Self::atom_va(p);
                runs.push(Run { x: view::OBJ.to_string(), fz: fz_of(&b.st), lh: lh64(&b.st), atom: Some([boxes.len() as i32, sz, 0, 0, va]), deco: deco.clone(), ..Default::default() });
                boxes.push((*p, sz));
            } else {
                runs_in(p, &mut runs, tgt.as_deref(), *see, deco.as_ref());
            }
        }
        (normalise(runs), boxes)
    }

    /// Inline content with atomic boxes in it, as a browser flows it: the boxes among the
    /// words on the same lines, a line breaking before or after a box as before or after a
    /// word, each box standing on the line's baseline (or where its vertical-align puts it) and
    /// the line as tall as what it holds, never less than one line of the block's own text.
    /// Returns its exact height (64ths of a px); rem: how far past y its exact top is, each line
    /// set from where the last one exactly ends.
    #[allow(clippy::too_many_arguments)]
    fn inline_flow(&mut self, cx: &mut Ctx, b: &LBox, pieces: &[Piece<'_>], x: i32, y: i32, w: i32, under: Rgba, rem: i64) -> i64 {
        let (mut runs, boxes) = self.flow_runs(b, pieces, w);
        if runs.is_empty() {
            return 0;
        }
        // each box's height and baseline (in 64ths of a px), measured at its width
        let mut hs: Vec<i32> = vec![0; boxes.len()];
        for r in runs.iter_mut() {
            if let Some(a) = r.atom.as_mut() {
                let (it, sz) = boxes[a[0] as usize];
                let (h, ah64, ab64) = self.atom_metrics(cx, it, sz, w, under);
                let (_, up) = Self::atom_va(it);
                a[2] = ah64 as i32;
                a[3] = (ab64 + up as i64 * 64) as i32;
                hs[a[0] as usize] = h;
            }
        }
        let node_st = face_st(b);
        let mut acc: i64 = rem;
        for line in run_lines(&runs) {
            // an empty line (two breaks in a row): one line of the block's own text high
            let ln: Vec<Run> = if line.is_empty() { vec![Run { x: " ".to_string(), fz: fz_of(&b.st), lh: lh64(&b.st), ..Default::default() }] } else { line };
            let ltext: String = ln.iter().map(|r| r.x.as_str()).collect();
            let rvals: Vec<Value> = ln.iter().map(|r| r.value()).collect();
            let node = json::obj(vec![("t", Value::Str("text".to_string())), ("x", Value::Str(ltext)), ("r", Value::Arr(rvals.clone())), ("st", node_st.clone())]);
            // white-space: nowrap keeps it on one line, however wide
            let wl = if b.st.nowrap { w.max(run_width(&ln) + 4) } else { w };
            let at = r64(acc);
            let top = y + at;
            let saved = (cx.fg, cx.bg);
            if let Some(c) = b.st.color {
                cx.fg = pack(c, under);
            }
            cx.bg = pack(under, (0, 0, 0, 1.0));
            view::set_rich_rem(acc - at as i64 * 64);
            view::rich_text(cx, &node, &rvals, x, top, wl);
            acc += view::rich_h64();
            cx.fg = saved.0;
            cx.bg = saved.1;
            let placed = view::atoms_take();
            let (fb64, lb64) = view::last_bases64();
            if self.base_on && self.base.is_none() {
                // the first line of the box a row is measuring: where its baseline is
                self.base = Some(top + view::last_first_base());
                self.base64 = Some(top as i64 * 64 + fb64);
            }
            if self.last_on {
                self.last = Some(top + view::last_line_base());
                self.last64 = Some(top as i64 * 64 + lb64);
            }
            if cx.draw {
                for (k, ax, ay, af) in placed {
                    let Some(&(it, sz)) = boxes.get(k) else { continue };
                    // drawn where the line put it, from its exact top (its edges where they fall,
                    // as a browser snaps them); what is inside says nothing of this line's baseline
                    let watch = (std::mem::replace(&mut self.base_on, false), std::mem::replace(&mut self.last_on, false));
                    self.yf = af;
                    // (its percentages are of the line's block, not of itself)
                    self.flex_w = Some(sz);
                    self.block(cx, it, ax, ay, w, under, 0);
                    self.base_on = watch.0;
                    self.last_on = watch.1;
                    if let Some(t) = &it.tag {
                        self.hits.push((ax, ay, sz, hs[k], t.clone(), it.attr("name").or_else(|| it.attr("id")).unwrap_or("").to_string()));
                    }
                }
            }
        }
        acc - rem
    }

    /// One line of inline content, as wide as it wants: its words and boxes side by side, as
    /// inline_flow lays them on one line.
    fn inline_max(&mut self, b: &LBox, pending: &[&LBox], cbw: i32) -> i32 {
        crate::text::ceil64(self.inline_max64(b, pending, cbw))
    }

    /// inline_max exactly (64ths of a px).
    fn inline_max64(&mut self, b: &LBox, pending: &[&LBox], cbw: i32) -> i64 {
        // (at its widest, also where it is asked for inside something measured at its least)
        let was = std::mem::replace(&mut self.least, false);
        let (runs, _) = self.flow_runs(b, &inline_pieces(pending), cbw);
        self.least = was;
        run_width64(&runs)
    }

    /// Returns the exact height (64ths of a px); rem: how far past y its exact top is.
    fn flush_inline(&mut self, cx: &mut Ctx, b: &LBox, pending: &[&LBox], x: i32, y: i32, w: i32, under: Rgba, prev_mb: &mut i64, rem: i64) -> i64 {
        let pieces = inline_pieces(pending);
        if pieces.iter().any(|p| p.0.atomic) {
            // boxes among the words
            let h64 = self.inline_flow(cx, b, &pieces, x, y, w, under, rem);
            *prev_mb = 0;
            return h64;
        }
        let mut h64: i64 = 0;
        let mut runs = Vec::new();
        for (ib, tgt, see, deco) in pieces.iter() {
            runs_in(ib, &mut runs, tgt.as_deref(), *see, deco.as_ref());
        }
        let runs = normalise(runs);
        if runs.is_empty() {
            return 0;
        }
        {
            let text: String = runs.iter().filter(|r| !r.br).map(|r| r.x.as_str()).collect();
            let said = text.trim().chars().count();
            let head: String = text.trim().chars().take(28).collect();
            let saved = (cx.fg, cx.bg);
            if let Some(c) = b.st.color {
                cx.fg = pack(c, under);
            }
            cx.bg = pack(under, (0, 0, 0, 1.0));
            // one paragraph for each line the line breaks make, each from where the last
            // exactly ends
            let mut tacc: i64 = rem;
            for line in run_lines(&runs) {
                // an empty line (two breaks in a row): one line of the block's own text high
                let ln: Vec<Run> = if line.is_empty() { vec![Run { x: " ".to_string(), fz: fz_of(&b.st), lh: lh64(&b.st), ..Default::default() }] } else { line };
                let ltext: String = ln.iter().map(|r| r.x.as_str()).collect();
                let rvals: Vec<Value> = ln.iter().map(|r| r.value()).collect();
                let mut node: Vec<(&str, Value)> = vec![("t", Value::Str("text".to_string())), ("x", Value::Str(ltext)), ("r", Value::Arr(rvals.clone()))];
                node.push(("st", face_st(b)));
                let node = json::obj(node);
                // white-space: nowrap keeps the text on one line, however wide (the box's
                // overflow rule decides what of it shows)
                // a line cut short at a box's edge that clips it ends in an ellipsis
                // (text-overflow: ellipsis)
                let ln = if b.st.nowrap && b.st.ellipsis && b.st.ovx.is_some() && run_width(&ln) > w { ellipsize_runs(&ln, w) } else { ln };
                let rvals: Vec<Value> = ln.iter().map(|r| r.value()).collect();
                let wl = if b.st.nowrap { w.max(run_width(&ln) + 4) } else { w };
                let at = r64(tacc);
                let top = y + at;
                view::set_rich_rem(tacc - at as i64 * 64);
                view::rich_text(cx, &node, &rvals, x, top, wl);
                tacc += view::rich_h64();
                let (fb64, lb64) = view::last_bases64();
                if self.base_on && self.base.is_none() {
                    // the first line of the box a row is measuring: where its baseline is
                    self.base = Some(top + view::last_first_base());
                    self.base64 = Some(top as i64 * 64 + fb64);
                }
                if self.last_on {
                    self.last = Some(top + view::last_line_base());
                    self.last64 = Some(top as i64 * 64 + lb64);
                }
            }
            cx.fg = saved.0;
            cx.bg = saved.1;
            let th = r64(tacc);
            if cx.draw && w < 110 && said >= 20 && !b.st.nowrap {
                // a sentence squeezed into a strip (five lines or more in under 110 px): the
                // board's log names the boxes around it, so the rule that squeezed it shows
                let lh1 = line_h(fr(0, fz_of(&b.st))).max(1);
                if th >= 5 * lh1 {
                    let from = self.chain.len().saturating_sub(6);
                    note_text(format!("text squeezed into a {} px strip ({} lines): \"{}\" in {}", w, th / lh1, head, self.chain[from..].join(" > ")));
                }
            }
            h64 += tacc - rem;
            *prev_mb = 0;
        }
        h64
    }

    /// Lay out (and when cx.draw, paint) a block box; returns (outer height, mt, mb).
    pub fn block(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, cbw: i32, under: Rgba, min_box_h: i32) -> (i32, i32, i32) {
        // whether its parent is a preserve-3d box of the 3D context being drawn: asked by the box
        // itself, set by it for its own children, given back to its siblings after
        let up = self.p3d_in;
        self.p3d_up = up;
        let r = self.block_in(cx, b, x, y, cbw, under, min_box_h);
        self.p3d_in = up;
        r
    }

    fn block_in(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, cbw: i32, under: Rgba, min_box_h: i32) -> (i32, i32, i32) {
        let in3d = std::mem::take(&mut self.p3d_up);
        let st = &b.st;
        let fixed = self.fix_h.take();
        // a flex row's item: the outer width the row gave it (cbw is then the row's own width,
        // which the item's percentages are of); the height a percentage height is of
        let flex_w = self.flex_w.take();
        let pct_h = self.pct_h.take();
        let flow = std::mem::take(&mut self.flow_kid);
        let li_num = std::mem::take(&mut self.li_num);
        let no_fade = std::mem::take(&mut self.fade_off);
        let no_ds = std::mem::take(&mut self.ds_off);
        // its exact top: this far (64ths of a px) past y
        let yf = std::mem::take(&mut self.yf);
        if st.fade > 0 && b.tag.is_some() && cx.draw && !no_fade && !st.invisible {
            // partly faded (opacity below 1): measured, drawn as it would be, then mixed into
            // what was there before by its opacity, over the rows it covers and a little past
            // them (for what hangs out of it). What a browser does with the box as one picture.
            cx.draw = false;
            let watch = std::mem::replace(&mut self.base_on, false);
            self.fix_h = fixed;
            self.flex_w = flex_w;
            self.pct_h = pct_h;
            self.flow_kid = flow;
            self.li_num = li_num;
            self.yf = yf;
            let m = self.block(cx, b, x, y, cbw, under, min_box_h);
            self.base_on = watch;
            cx.draw = true;
            let pad = round(16.0 * sc());
            let sw = scr_w();
            let rows = (cx.cv.px.len() / sw.max(1) as usize) as i32;
            let top = (y - cx.scroll - pad).clamp(0, rows);
            let bot = (y - cx.scroll + m.0 + pad).clamp(0, rows);
            let (lo, hi) = ((top * sw) as usize, (bot * sw) as usize);
            let keep: Vec<u32> = if hi > lo { cx.cv.px[lo..hi].to_vec() } else { Vec::new() };
            self.fix_h = fixed;
            self.flex_w = flex_w;
            self.pct_h = pct_h;
            self.flow_kid = flow;
            self.li_num = li_num;
            self.fade_off = true;
            self.ds_off = no_ds;
            self.yf = yf;
            let out = self.block(cx, b, x, y, cbw, under, min_box_h);
            let a = 255 - st.fade as u32;
            for (k, old) in keep.iter().enumerate() {
                let new = cx.cv.px[lo + k];
                if new != *old {
                    cx.cv.px[lo + k] = crate::gfx::mix(*old, new, a);
                }
            }
            return out;
        }
        if st.invisible && cx.draw {
            // there, but showing nothing (faded or scaled to nothing): it keeps its place
            cx.draw = false;
            self.fix_h = fixed;
            self.flex_w = flex_w;
            self.pct_h = pct_h;
            self.flow_kid = flow;
            self.li_num = li_num;
            self.yf = yf;
            let out = self.block(cx, b, x, y, cbw, under, min_box_h);
            cx.draw = true;
            return out;
        }
        let tf_off = std::mem::take(&mut self.tf_off);
        // preserve-3d keeps its children's depth unless the box groups what is in it (clips it,
        // fades it): then it is flat, as a browser makes it
        let p3d = st.p3d && st.ovx.is_none() && st.ovy.is_none() && st.fade == 0 && st.dshadow.is_none();
        if (!st.tf.is_empty() || p3d) && b.tag.is_some() && cx.draw && !tf_off {
            // more than a move (rotate, scale, skew, a turn in depth): measured, drawn flat on a
            // layer of its own, then laid onto the page through its matrix about its origin, in
            // the perspective its parent gives it, as a browser draws a transformed box
            let persp = self.persp;
            let again = move |me: &mut Layout| {
                me.fix_h = fixed;
                me.flex_w = flex_w;
                me.pct_h = pct_h;
                me.flow_kid = flow;
                me.li_num = li_num;
                me.yf = yf;
                me.fade_off = no_fade;
                me.ds_off = no_ds;
            };
            cx.draw = false;
            let watch = std::mem::replace(&mut self.base_on, false);
            again(self);
            let out = self.block(cx, b, x, y, cbw, under, min_box_h);
            self.base_on = watch;
            cx.draw = true;
            let bbox = self.bbox;
            if !self.turned(cx, b, x, y, cbw, under, min_box_h, bbox, persp, in3d, p3d, &again) {
                // a matrix with nothing to show through it (flattened to a line): drawn as it is
                again(self);
                self.tf_off = true;
                self.block(cx, b, x, y, cbw, under, min_box_h);
            }
            return out;
        }
        // a drop shadow (filter: drop-shadow): the box drawn over black and over white across the
        // rows it covers, so how much of each pixel it covers is known; that blurred (a Gaussian
        // of its blur), moved and tinted is laid under it, then the box is drawn over its shadow,
        // as a browser draws a box with that filter
        if let Some(ds) = st.dshadow.filter(|_| b.tag.is_some() && cx.draw && !no_ds) {
            let again = move |me: &mut Layout| {
                me.fix_h = fixed;
                me.flex_w = flex_w;
                me.pct_h = pct_h;
                me.flow_kid = flow;
                me.li_num = li_num;
                me.yf = yf;
                me.fade_off = no_fade;
                me.tf_off = true;
                me.ds_off = true;
            };
            cx.draw = false;
            let watch = std::mem::replace(&mut self.base_on, false);
            again(self);
            let m = self.block(cx, b, x, y, cbw, under, min_box_h);
            self.base_on = watch;
            cx.draw = true;
            self.drop_shadow(cx, b, x, y, cbw, under, min_box_h, m.0, ds, &again);
            again(self);
            return self.block(cx, b, x, y, cbw, under, min_box_h);
        }
        // its children are planes of the 3D context being drawn when it is a preserve-3d box of it
        self.p3d_in = p3d && self.c3.is_some();
        // position: relative: nudged from where it sits; nothing else moves
        let (x, y) = if st.position.as_deref() == Some("relative") {
            let dx = match (st.pos_left, st.pos_right) {
                (Some(l), _) => px(l, cbw),
                (None, Some(r)) => -px(r, cbw),
                _ => 0,
            };
            let dy = match st.pos_top {
                Some(t) if !t.relative() => px(t, cbw),
                _ => match st.pos_bottom {
                    Some(bm) if !bm.relative() => -px(bm, cbw),
                    _ => 0,
                },
            };
            (x + dx, y + dy)
        } else {
            (x, y)
        };
        let m = margins_of(b);
        let mut p = st.padding4;
        if let Some(t) = &b.tag {
            if let Some(pl) = ua_pad_left(t) {
                if !st.padding_set {
                    p[3] = BoxLen::Px(pl);
                }
            }
        }
        let bw = st.border4;
        let (mr, mut ml) = (px(m[1], cbw), px(m[3], cbw));
        let (pr, pl) = (px(p[1], cbw), px(p[3], cbw));
        let (bt, br, bb, bl) = (bw_px(bw[0]), bw_px(bw[1]), bw_px(bw[2]), bw_px(bw[3]));
        // a block in a block's flow with nothing between its edge and its first (last) child:
        // their margins meet, the larger standing for both (a browser's margin collapsing)
        let kid_mt = if flow && top_open(b) { first_flow_block(b).map(eff_mt64) } else { None };
        // down the page its lengths are exact (64ths of a px, as a browser keeps them) from its
        // exact top (yf past y), and each of its edges is where its exact place rounds to, as a
        // browser paints a box: a long page keeps to a browser's sums, not drifting a little at
        // every margin, padding and line
        let mt64 = match kid_mt {
            Some(k) => px64(m[0], cbw).max(k),
            None => px64(m[0], cbw),
        };
        let (pt64, pb64) = (px64(p[0], cbw), px64(p[2], cbw));
        let e_top = yf + mt64;
        let mt = r64(e_top);
        let e_in = e_top + bt as i64 * 64 + pt64;
        let pt = r64(e_in) - mt - bt;
        let rem_in = e_in - r64(e_in) as i64 * 64;
        // a length down the box from its content's exact top, in whole pixels where it ends
        let snap = |v: i64| r64(e_in + v) - r64(e_in);
        let open_bottom = flow && !own_context(b) && bb == 0 && zero_len(p[2]) && matches!(st.height, None | Some(BoxLen::Auto)) && st.min_height.is_none() && st.aspect.is_none() && fixed.is_none() && min_box_h == 0;
        let edges = pl + pr + bl + br;
        let mut pic_auto = false;
        let mut cw = match (flex_w, st.width) {
            (Some(fw), _) => fw - ml - mr - edges,
            (None, Some(w)) if w != BoxLen::Auto => {
                let w = px(w, cbw);
                if st.border_box { w - edges } else { w }
            }
            // as wide as what is in it, at its least, at its widest, or at its widest in the room
            (None, _) if st.fit > 0 && !b.tag_in(&["img", "svg", "canvas"]) => {
                let (inner, outer) = edges_of(b, cbw);
                let most = self.intrinsic0_of(b, cbw, false, true) - inner - outer;
                let least = if st.fit == 2 { 0 } else { self.min_content_of(b, cbw, false, true) - inner - outer };
                match st.fit {
                    1 => least,
                    2 => most,
                    _ => most.min((cbw - ml - mr - edges).max(least)),
                }
            }
            // a picture: as wide as its own size makes it (picture_w), else what it is given
            _ => match if b.tag_in(&["img", "svg", "canvas"]) { self.picture_w(b, px(p[0], cbw) + px(p[2], cbw) + bt + bb) } else { None } {
                Some(v) => {
                    pic_auto = true;
                    v
                }
                None => cbw - ml - mr - edges,
            },
        };
        if let Some(mx) = st.max_width {
            cw = cw.min(px(mx, cbw) - if st.border_box { edges } else { 0 });
        }
        if let Some(mn) = st.min_width {
            cw = cw.max(px(mn, cbw) - if st.border_box { edges } else { 0 });
        }
        cw = cw.max(0);
        let table = disp_of(b) == "table";
        if table && flex_w.is_none() {
            // a table: as wide as its columns want when its width is auto (never wider than
            // it is given), never narrower than its columns' least
            let (gmin, gmax) = self.table_minmax(b, cbw);
            if st.width.is_none() || st.width == Some(BoxLen::Auto) {
                cw = cw.min(gmax.max(gmin));
            }
            cw = cw.max(gmin);
        }
        let outer = cw + edges;
        if flex_w.is_none() && (st.width.is_some() || st.fit > 0 || st.max_width.is_some() || table || pic_auto) {
            if m[1] == BoxLen::Auto && m[3] == BoxLen::Auto {
                ml = ((cbw - outer) / 2).max(0);
            } else if m[3] == BoxLen::Auto {
                ml = (cbw - outer - mr).max(0);
            }
        }
        let bx = x + ml;
        // a box shaped by a mask (an icon): its colour shows only where the mask's picture has
        // ink, drawn after its edges (it fills no rectangle of its own)
        let mask_ink = if st.mask_url.is_some() { st.bg.map(|c| pack(c, under)) } else { None };
        // the page's own background drawn apart, fixed to the screen (render_page's backdrop):
        // html's and body's colour and layers are not drawn with the page
        let root_skip = self.root_back && (b.tag_is("html") || b.tag_is("body"));
        // a box with gradient layers: its own colour under them (its gradients are painted over
        // what is under the box, pixel by pixel)
        let bg = if st.mask_url.is_some() || root_skip {
            None
        } else if !st.grads.is_empty() {
            st.bgc.map(|c| pack(c, under))
        } else {
            st.bg.map(|c| pack(c, under))
        };
        let inner_under = st.bg.map(|c| over(c, under)).unwrap_or(under);
        let cy = y + mt + bt + pt;
        // the box's own inner height where it is known before its content is: a set height, a
        // percentage of a known height, one held between a top and a bottom (exact)
        let edges64 = pt64 + pb64 + (bt + bb) as i64 * 64;
        let mut own64: Option<i64> = None;
        let set64: Option<i64> = match (st.height, pct_h) {
            (Some(BoxLen::Px(hh)), _) => Some((hh * sc() * 64.0) as i64),
            (Some(BoxLen::Pct(n)), Some(of)) => Some((of as f64 * n / 100.0 * 64.0) as i64),
            _ => None,
        };
        if let Some(hh) = set64 {
            own64 = Some((if st.border_box { hh - edges64 } else { hh }).max(0));
        }
        if let Some(f) = fixed {
            own64 = Some((f as i64 * 64 - edges64).max(0));
        }
        // aspect-ratio and no height of its own: its height from its width (of the box its
        // box-sizing names; the division rounded down to a 64th, as a browser's layout units
        // divide), unless it says auto and is a picture with a shape of its own (a loaded
        // image, an svg with a viewBox or both sizes; a canvas's own shape gives way, as in
        // Chromium). A picture or a box that scrolls is that tall; any other box at least that
        // tall (what is in it can make it taller)
        let mut ar_min64: Option<i64> = None;
        if let (Some((r, auto)), None, None, 0) = (st.aspect, set64, fixed, min_box_h) {
            let replaced = b.tag_in(&["img", "svg", "canvas"]);
            let natural = match &b.svg {
                Some(e) => crate::svg::Svg::new(e).has_ratio(),
                None => b.tag_is("img") && self.images.size(b.attr("src").unwrap_or("")).is_some(),
            };
            if !(auto && natural) {
                let wb = if st.border_box { outer } else { cw } as i64 * 64;
                let hb = (wb as f64 / r) as i64;
                let c64 = (if st.border_box { hb - edges64 } else { hb }).max(0);
                if replaced || st.ovy.is_some() {
                    own64 = Some(c64);
                } else {
                    ar_min64 = Some(c64);
                }
            }
        }
        let own_h: Option<i32> = own64.map(snap);
        self.kid_h = own_h;
        self.absorb = kid_mt.is_some();
        let clips_set = st.ovy.is_some() && (own_h.is_some() || fixed.is_some());
        self.in_clip += clips_set as i32;
        self.yf = rem_in;
        self.row_ext = None;
        // the baselines its content sets as it is measured (moved down with it below, when the
        // box centres its content)
        let had_base = self.base.is_some();
        let last0 = self.last.take();
        let last0_64 = self.last64.take();
        self.content(cx, b, bx + bl + pl, cy, cw, inner_under, true);
        let set_last = self.last.is_some();
        if !set_last {
            self.last = last0;
            self.last64 = last0_64;
        }
        let (cont64, tail64) = self.cex;
        // a row that scrolls sideways and settles on its items: where it starts, unscrolled
        let snap0 = match self.row_ext.take() {
            Some(e) if st.snap_x != 0 && st.display.as_deref() == Some("flex") && !st.flex_direction.starts_with("column") => snap_start(st.snap_x, e, pl, pr, cw),
            _ => 0,
        };
        self.in_clip -= clips_set as i32;
        self.kid_h = None;
        self.last_mb = 0;
        // the last child's bottom margin meets this box's: it goes below the box
        let mut h64 = cont64;
        let mb64 = if open_bottom {
            h64 -= tail64;
            px64(m[2], cbw).max(tail64)
        } else {
            px64(m[2], cbw)
        };
        let nat64 = h64;
        if let (Some(oh), None) = (own64, fixed) {
            h64 = oh;
        }
        if let Some(a) = ar_min64 {
            h64 = h64.max(a);
        }
        // max-height holds a box of content; a picture or a control keeps the size it is drawn at
        // (its box and what is drawn stay one size)
        let drawn_whole = b.tag_is("img") || b.tag_is("svg") || b.tag_is("input") || b.tag_is("select") || b.tag_is("textarea");
        if let (Some(BoxLen::Px(mx)), false) = (st.max_height, drawn_whole) {
            h64 = h64.min(((mx * sc() * 64.0) as i64 - if st.border_box { edges64 } else { 0 }).max(0));
        }
        if let Some(BoxLen::Px(mh)) = st.min_height {
            h64 = h64.max((mh * sc() * 64.0) as i64 - if st.border_box { edges64 } else { 0 });
        }
        h64 = h64.max(0).max(min_box_h as i64 * 64 - edges64);
        if let Some(f) = fixed {
            // held between its top and bottom: exactly that tall
            h64 = (f as i64 * 64 - edges64).max(0);
        } else if matches!(st.ovy.as_deref(), Some("auto") | Some("scroll")) && nat64 > h64 && self.oof == 0 && self.in_clip == 0 && snap(h64) * 2 >= self.view_h {
            // a screen-sized box in the page's own flow that would scroll inside itself: it
            // takes its content's height and the page scrolls instead. Not one that only clips
            // (overflow: hidden shows its set height, as a browser does), nor one inside a box
            // that clips at a set height (grown, it would be cut off there: it scrolls inside)
            h64 = nat64;
        }
        let natural = snap(nat64);
        let h = snap(h64);
        // its bottom edges where their exact places fall
        let e_cb = e_in + h64;
        let e_bot = e_cb + pb64 + bb as i64 * 64;
        let pb = r64(e_bot) - bb - r64(e_cb);
        let e_out = e_bot + mb64;
        let mb = r64(e_out) - r64(e_bot);
        let exact = (e_out - yf, mt64, mb64);
        let over_y = natural - h;
        // a box taller than its content: where the content starts in it, and for a one-line flex
        // row the height its line takes
        let mut voff = 0;
        let mut row_cross: Option<i32> = None;
        if st.display.as_deref() == Some("flex") && !st.flex_direction.starts_with("column") {
            // a row whose height is its own (set, stretched, held by max-height, or more than its
            // content): one line takes it all; wrapped lines share it by align-content
            if h != natural || own_h.is_some() || min_box_h > 0 {
                row_cross = Some(h);
            }
        } else if h > natural {
            voff = spare_top(b, h - natural);
            // its words where they are drawn: a 44px button's in its middle, and its baseline
            // with them (so a row of them stands on the line as in a browser, not a px low)
            if !had_base {
                if let Some(v) = self.base.as_mut() {
                    *v += voff;
                }
                if let Some(v) = self.base64.as_mut() {
                    *v += voff as i64 * 64;
                }
            }
            if set_last {
                if let Some(v) = self.last.as_mut() {
                    *v += voff;
                }
                if let Some(v) = self.last64.as_mut() {
                    *v += voff as i64 * 64;
                }
            }
        }
        // a box held to a screen-sized height with no overflow rule, its content running past
        // it: clipped and scrolled inside itself, so what is below can be reached
        let reach = fixed.is_some() && st.ovy.is_none() && over_y > 16 && h * 3 >= self.view_h;
        let clip_y = over_y > 0 && (st.ovy.is_some() || reach);
        let clip_x = st.ovx.is_some();
        let bh = h + pt + pb + bt + bb;
        self.bbox = (bx, y + mt, outer, bh);
        if cx.draw {
            // the eye this box gives its children when it has perspective (none otherwise: a
            // grandchild is in its own parent's)
            let persp_in = self.persp;
            self.persp = st.persp.map(|d| {
                let s = sc();
                let (ex, ey) = match st.pso {
                    Some((a, c)) => (crate::xform::len_of(a, outer as f64, s), crate::xform::len_of(c, bh as f64, s)),
                    None => (outer as f64 / 2.0, bh as f64 / 2.0),
                };
                (bx as f64 + ex, (y + mt) as f64 + ey, d * s)
            });
            let mut sy = y + mt - cx.scroll;
            match st.position.as_deref() {
                Some("sticky") => {
                    if let Some(t) = st.pos_top {
                        sy = sy.max(px(t, cbw));
                    }
                }
                _ => {}
            }
            let r = corner_r(st, outer, bh);
            // each side's colour (top, right, bottom, left): its own where the page says it, else
            // the border's; a side with no width has none
            let widths = [bt, br, bb, bl];
            let mut cols: [Option<u32>; 4] = [None; 4];
            for i in 0..4 {
                if widths[i] > 0 {
                    cols[i] = st.bd4[i].or(st.bd).map(|c| pack(c, under));
                }
            }
            // one colour all round: drawn as a frame (rounded corners and all)
            let drawn: Vec<u32> = cols.iter().flatten().copied().collect();
            let bd = if !drawn.is_empty() && drawn.iter().all(|c| *c == drawn[0]) && (0..4).all(|i| widths[i] == 0 || cols[i].is_some()) { Some(drawn[0]) } else { None };
            // a see-through background (a colour with alpha) is mixed into what is already drawn
            // under the box (its parent, words or a box under it, a picture), as a browser lays it
            // over them. (It was mixed with one colour taken to be under it and painted solid,
            // which hid what was really there: the Parlor's pad over its hint.)
            let seethru = if st.grads.is_empty() && st.mask_url.is_none() && !root_skip { st.bga } else { None };
            // its colour in its content box (its bottom layer's background-clip: content-box):
            // drawn there after its frame, nothing of it in its padding
            let clip_content = st.bg_geo.last().map(|g| g.clip == 2).unwrap_or(false) && st.mask_url.is_none() && !root_skip;
            let (bg, bg_in) = if clip_content { (None, bg) } else { (bg, None) };
            let (seethru, seethru_in) = if clip_content { (None, seethru) } else { (seethru, None) };
            // its shadows (box-shadow), outside it: the first on top, so drawn last; what is
            // inside the box is put back (a shadow never shows through the box)
            if !st.shadows.is_empty() && outer > 0 && bh > 0 {
                let keep = cx.cv.region_keep(bx, sy, outer, bh);
                for s in st.shadows.iter().rev() {
                    let (ox, oy, blur, spread) = (round(s.0 * sc()), round(s.1 * sc()), round(s.2 * sc()), round(s.3 * sc()));
                    let c = ((s.4 .0.clamp(0, 255) as u32) << 16) | ((s.4 .1.clamp(0, 255) as u32) << 8) | (s.4 .2.clamp(0, 255) as u32);
                    let a = round(s.4 .3 * 255.0).clamp(0, 255) as u32;
                    let rr = if r > 0 { (r + spread).max(0) } else { 0 };
                    cx.cv.shadow(bx + ox - spread, sy + oy - spread, outer + 2 * spread, bh + 2 * spread, rr, c, a, blur, (bx, sy, outer, bh, r));
                }
                cx.cv.inside_back(bx, sy, outer, bh, r, &keep);
            }
            // a dashed or dotted side: each side drawn on its own, in its pieces
            let dashed = (0..4).any(|i| st.bst[i] != 0 && widths[i] > 0);
            let side = |cv: &mut crate::gfx::Canvas, k: usize, x: i32, y: i32, w: i32, h: i32, c: u32| {
                match st.bst[k] {
                    0 => cv.fill(x, y, w, h, c),
                    s => cv.dashes(x, y, w, h, k == 0 || k == 2, s == 2, c),
                }
            };
            if let Some(sc0) = seethru {
                // inside its frame, its corners rounded as the frame's inner edge
                let rgb = |c: Rgba| ((c.0.clamp(0, 255) as u32) << 16) | ((c.1.clamp(0, 255) as u32) << 8) | (c.2.clamp(0, 255) as u32);
                let inner = (bx + bl, sy + bt, outer - bl - br, bh - bt - bb, (r - bt).max(0));
                cx.cv.round_rect_a(inner.0, inner.1, inner.2, inner.3, inner.4, rgb(sc0), round(sc0.3 * 255.0).clamp(0, 255) as u32);
                // its frame: one colour all round, a ring with its corners rounded (mixed in too
                // where it is see-through); else each side as a solid box's
                let raw = (0..4).find_map(|i| if widths[i] > 0 { st.bd4[i].or(st.bd) } else { None });
                match (bd, raw) {
                    (Some(_), Some(c)) if bt > 0 && !dashed => {
                        cx.cv.ring_a(bx, sy, outer, bh, r, inner, rgb(c), round(c.3 * 255.0).clamp(0, 255) as u32);
                    }
                    _ => {
                        if let Some(c) = cols[0] {
                            side(cx.cv, 0, bx, sy, outer, bt, c);
                        }
                        if let Some(c) = cols[2] {
                            side(cx.cv, 2, bx, sy + bh - bb, outer, bb, c);
                        }
                        if let Some(c) = cols[3] {
                            side(cx.cv, 3, bx, sy, bl, bh, c);
                        }
                        if let Some(c) = cols[1] {
                            side(cx.cv, 1, bx + outer - br, sy, br, bh, c);
                        }
                    }
                }
            } else if let (Some(bdc), true, false) = (bd, bt > 0, dashed) {
                cx.cv.round_rect(bx, sy, outer, bh, r, bdc);
                match bg {
                    Some(c) => cx.cv.round_rect(bx + bl, sy + bt, outer - bl - br, bh - bt - bb, (r - bt).max(0), c),
                    None => cx.cv.round_rect(bx + bl, sy + bt, outer - bl - br, bh - bt - bb, (r - bt).max(0), pack(if st.grads.is_empty() && !clip_content { inner_under } else { under }, (0, 0, 0, 1.0))),
                }
            } else {
                // a line on some sides only, or sides of different colours (a rule under a row, an
                // accent bar down one side), or dashed or dotted: the background, then each side
                // over it, top and bottom across, left and right down
                if let Some(c) = bg {
                    cx.cv.round_rect(bx, sy, outer, bh, r, c);
                }
                if let Some(c) = cols[0] {
                    side(cx.cv, 0, bx, sy, outer, bt, c);
                }
                if let Some(c) = cols[2] {
                    side(cx.cv, 2, bx, sy + bh - bb, outer, bb, c);
                }
                if let Some(c) = cols[3] {
                    side(cx.cv, 3, bx, sy, bl, bh, c);
                }
                if let Some(c) = cols[1] {
                    side(cx.cv, 1, bx + outer - br, sy, br, bh, c);
                }
            }
            // its background layers, the bottom one first (gradients, linear, radial, repeating,
            // and pictures; a page's grid of lines among them), each sized, placed and repeated as
            // the page says, in its padding box (its content box where it says so); the picture
            // that shapes it (a mask) in its colour
            let pad_box = (bx + bl, sy + bt, (outer - bl - br).max(0), (bh - bt - bb).max(0));
            if clip_content {
                let pr0 = (r - bt.max(bl)).max(0);
                let inside = (pad_box.0 + pl, pad_box.1 + pt, (pad_box.2 - pl - pr).max(0), (pad_box.3 - pt - r64(pb64)).max(0), (pr0 - pt.max(pl)).max(0));
                if let Some(c) = bg_in {
                    cx.cv.round_rect(inside.0, inside.1, inside.2, inside.3, inside.4, c);
                } else if let Some(c) = seethru_in {
                    let rgb = ((c.0.clamp(0, 255) as u32) << 16) | ((c.1.clamp(0, 255) as u32) << 8) | (c.2.clamp(0, 255) as u32);
                    cx.cv.round_rect_a(inside.0, inside.1, inside.2, inside.3, inside.4, rgb, round(c.3 * 255.0).clamp(0, 255) as u32);
                }
            }
            if (!st.grads.is_empty() || !st.bg_pics.is_empty()) && !root_skip {
                let pr0 = (r - bt.max(bl)).max(0);
                let pbot = r64(pb64);
                let boxes = BgBoxes {
                    border: (bx, sy, outer, bh, r),
                    pad: (pad_box.0, pad_box.1, pad_box.2, pad_box.3, pr0),
                    content: (pad_box.0 + pl, pad_box.1 + pt, (pad_box.2 - pl - pr).max(0), (pad_box.3 - pt - pbot).max(0), (pr0 - pt.max(pl)).max(0)),
                    view: (0, -cx.scroll, scr_w(), self.view_h, 0),
                };
                self.paint_layers(cx, st, &boxes);
            }
            // its inner shadows (box-shadow inset), over its background inside its padding box:
            // the first on top, so drawn last
            if !st.ishadows.is_empty() {
                let (px0, py0, pw, ph) = pad_box;
                let pr = (r - bt.max(bl)).max(0);
                for s in st.ishadows.iter().rev() {
                    let (ox, oy, blur, spread) = (round(s.0 * sc()), round(s.1 * sc()), round(s.2 * sc()), round(s.3 * sc()));
                    let c = ((s.4 .0.clamp(0, 255) as u32) << 16) | ((s.4 .1.clamp(0, 255) as u32) << 8) | (s.4 .2.clamp(0, 255) as u32);
                    let a = round(s.4 .3 * 255.0).clamp(0, 255) as u32;
                    let hole = (px0 + ox + spread, py0 + oy + spread, pw - 2 * spread, ph - 2 * spread, (pr - spread).max(0));
                    cx.cv.inset_shadow(px0, py0, pw, ph, pr, hole, c, a, blur);
                }
            }
            if let (Some(u), Some(ink)) = (st.mask_url.clone(), mask_ink) {
                self.box_picture(cx, &u, pad_box, st.mask_fit, st.mask_mid, Some(ink));
            }
            if let Some(radio) = native_mark_of(b) {
                native_mark(cx.cv, bx, sy, outer, bh, radio, b.attr("checked").is_some(), b.attr("disabled").is_some(), st.accent, st.dark);
            }
            if b.attr("data-focus").is_some() {
                // the field that has the keyboard: outlined in the theme's accent
                let ac = cx.t.accent;
                cx.cv.fill(bx, sy, outer, 2, ac);
                cx.cv.fill(bx, sy + bh - 2, outer, 2, ac);
                cx.cv.fill(bx, sy, 2, bh, ac);
                cx.cv.fill(bx + outer - 2, sy, 2, bh, ac);
            }
            let shift = sy - (y + mt - cx.scroll);
            // the out-of-flow boxes this one is the containing block of (its padding box): those
            // with a negative z-index under its content, the rest over it
            let mine: Vec<&LBox> = if positioned(b) { own_abs(b) } else { Vec::new() };
            let early: Vec<&LBox> = if mine.is_empty() { Vec::new() } else { abs_under_flow(b) };
            let goes_under = |a: &LBox| {
                let z = a.st.z.unwrap_or(0);
                z < 0 || early.iter().any(|e| std::ptr::eq(*e, a))
            };
            // a box that clips (overflow) clips the out-of-flow boxes it is the containing block
            // of as well (a room's walls and floor, cut at its edges)
            // (down the page too where its overflow is not visible, though what flows in it fits:
            // the Parlor's bar, taller than itself, cut at the room's top)
            let abs_clip_y = clip_y || st.ovy.is_some();
            let abs_clip = |cv: &mut crate::gfx::Canvas| -> (i32, i32, i32, i32) {
                let c0 = cv.get_clip();
                if clip_x || abs_clip_y {
                    let (x0, x1) = if clip_x { (bx + bl, bx + outer - br) } else { (c0.0, c0.2) };
                    let (y0, y1) = if abs_clip_y { (sy + bt, sy + bh - bb) } else { (c0.1, c0.3) };
                    cv.restore_clip((c0.0.max(x0), c0.1.max(y0), c0.2.min(x1), c0.3.min(y1)));
                }
                c0
            };
            if mine.iter().any(|a| goes_under(a)) {
                let c0 = abs_clip(cx.cv);
                for a in mine.iter() {
                    if goes_under(*a) {
                        self.place_abs(cx, a, bx + bl, y + mt + bt + shift, outer - bl - br, bh - bt - bb, inner_under);
                    }
                }
                cx.cv.restore_clip(c0);
            }
            self.chain.push(chain_entry(b, outer));
            // round corners clip what is inside them as well: a box that cuts off what runs past
            // it (a pill of segments, a round badge), and a picture's own box
            let rin = (r - bt.max(bl)).max(0);
            let round_in = rin > 0 && ((st.ovx.is_some() && st.ovy.is_some()) || b.tag_in(&["img", "canvas", "video"]));
            let corners = if round_in { cx.cv.corners_keep(bx + bl, sy + bt, outer - bl - br, bh - bt - bb, rin) } else { Vec::new() };
            self.sel_box = if b.tag_is("select") { Some((bx + outer - br, sy + bh / 2)) } else { None };
            if clip_x || clip_y {
                // overflow: what runs past the box's own edges (inside its border) is not drawn,
                // and only what shows can be tapped; a box that scrolls is drawn moved by how
                // far it has been scrolled, sideways or down
                let key = scroll_key(b);
                let scroll_x = matches!(st.ovx.as_deref(), Some("auto") | Some("scroll"));
                let scroll_y = clip_y && (matches!(st.ovy.as_deref(), Some("auto") | Some("scroll")) || reach || (fixed.is_some() && h * 3 >= self.view_h));
                let off = if scroll_x { scroll_at(&key).unwrap_or(snap0) } else { 0 };
                let offy = if scroll_y { scroll_off(&format!("y:{}", key)).min(over_y).max(0) } else { 0 };
                let clip0 = cx.cv.get_clip();
                let (x0, x1) = if clip_x { (bx + bl, bx + outer - br) } else { (clip0.0, clip0.2) };
                let (y0, y1) = if clip_y { (sy + bt, sy + bh - bb) } else { (clip0.1, clip0.3) };
                let right0 = self.max_right;
                let n0 = self.h3.len();
                cx.cv.restore_clip((clip0.0.max(x0), clip0.1.max(y0), clip0.2.min(x1), clip0.3.min(y1)));
                self.max_right = 0;
                self.cross_hint = row_cross;
                self.kid_h = if own_h.is_some() || min_box_h > 0 { Some(h) } else { None };
                self.absorb = kid_mt.is_some();
                self.in_clip += clips_set as i32;
                self.yf = rem_in;
                self.content(cx, b, bx + bl + pl - off, cy + shift + voff - offy, cw, inner_under, false);
                self.in_clip -= clips_set as i32;
                self.cross_hint = None;
                self.kid_h = None;
                cx.cv.restore_clip(clip0);
                let reach_x = (self.max_right + off - (bx + bl + pl + cw)).max(0);
                self.max_right = right0;
                let mut k = n0;
                while k < self.h3.len() {
                    let (hx, hy, hw, hh) = (self.h3[k].0, self.h3[k].1, self.h3[k].2, self.h3[k].3);
                    let ex0 = if clip_x { hx.max(x0) } else { hx };
                    let ex1 = if clip_x { (hx + hw).min(x1) } else { hx + hw };
                    let ey0 = if clip_y { hy.max(y0) } else { hy };
                    let ey1 = if clip_y { (hy + hh).min(y1) } else { hy + hh };
                    if ex1 <= ex0 || ey1 <= ey0 {
                        self.h3.remove(k);
                    } else {
                        self.h3[k].0 = ex0;
                        self.h3[k].1 = ey0;
                        self.h3[k].2 = ex1 - ex0;
                        self.h3[k].3 = ey1 - ey0;
                        k += 1;
                    }
                }
                if self.geom_mode != 0 && (scroll_x || scroll_y) {
                    if let Some(j) = jid_of(b) {
                        self.geom.scrollers.extend_from_slice(&[j, if scroll_x { reach_x } else { 0 }, if scroll_y { over_y.max(0) } else { 0 }, off.max(0), offy]);
                    }
                }
                if scroll_x && reach_x > 0 {
                    let spec = json::obj(vec![("t", Value::Str("scrollx".to_string())), ("k", Value::Str(key.clone())), ("max", Value::Int(reach_x as i64))]);
                    self.h3.push((bx, y + mt - cx.scroll, outer, bh, spec.to_json(), String::new()));
                }
                if scroll_y && bh > 0 {
                    let spec = json::obj(vec![("t", Value::Str("scrolly".to_string())), ("k", Value::Str(format!("y:{}", key))), ("max", Value::Int(over_y as i64))]);
                    self.h3.push((bx, sy, outer, bh, spec.to_json(), String::new()));
                }
            } else {
                self.cross_hint = row_cross;
                self.kid_h = if own_h.is_some() || min_box_h > 0 { Some(h) } else { None };
                self.absorb = kid_mt.is_some();
                self.in_clip += clips_set as i32;
                self.yf = rem_in;
                self.content(cx, b, bx + bl + pl, cy + shift + voff, cw, inner_under, false);
                self.in_clip -= clips_set as i32;
                self.cross_hint = None;
                self.kid_h = None;
            }
            if round_in {
                cx.cv.corners_back(bx + bl, sy + bt, outer - bl - br, bh - bt - bb, rin, &corners);
            }
            // a textarea's resize grip in its corner, over what is in it, as Chromium paints it
            if b.tag_is("textarea") && !st.resize_none {
                draw_grip(cx.cv, bx + outer - br, sy + bh - bb);
            }
            self.chain.pop();
            if b.tag_is("li") && matches!(st.display.as_deref(), None | Some("list-item")) {
                // its marker, outside: ending where its content starts, on its first line
                let kind = st.lst.as_deref().unwrap_or("disc");
                if let Some(mk) = list_marker(kind, li_num) {
                    let f = fr(crate::text::kind_for(st.font_weight >= 600, st.ff, st.italic), fz_of(st));
                    let lq = lh64(st) as i64;
                    let asc = crate::text::ascent(f);
                    // on its line's baseline: the line height's leading above it as the text's
                    let half = if lq > 0 { (crate::view::lead64(lq, asc as i64, crate::text::descent(f) as i64).0 / 64) as i32 - asc } else { 0 };
                    let top = cy + shift + voff - cx.scroll + half;
                    let left = bx + bl + pl;
                    let col = st.color.map(|c| pack(c, under)).unwrap_or(cx.fg);
                    if matches!(kind, "disc" | "circle" | "square") || !LIST_WORDS.contains(&kind) {
                        // a symbol, drawn as a browser draws it: a dot, a ring or a square a third
                        // of the ascent across, a little above the middle of the line, its box (the
                        // symbol and 7 px) ending where the item's content starts
                        let d = (asc * 2 / 3 + 1) / 2;
                        let sx = left - (d + round(7.0 * sc())) + round(sc());
                        let sy0 = top + 3 * (asc - asc * 2 / 3) / 2;
                        match kind {
                            "square" => cx.cv.fill(sx, sy0, d, d, col),
                            "circle" => {
                                cx.cv.round_rect(sx, sy0, d, d, d, col);
                                cx.cv.round_rect(sx + 1, sy0 + 1, d - 2, d - 2, d, pack(under, (0, 0, 0, 1.0)));
                            }
                            _ => cx.cv.round_rect(sx, sy0, d, d, d, col),
                        }
                    } else {
                        let mw = crate::text::ceil64(crate::text::width64(&mk, f, 0));
                        cx.cv.text(&mk, left - mw, top, f, col);
                    }
                }
            }
            self.max_right = self.max_right.max(bx + outer);
            box_line(b, bx, y + mt, outer, bh);
            if self.geom_mode != 0 {
                if let Some(j) = jid_of(b) {
                    self.geom.rects.extend_from_slice(&[j, bx, sy, outer, bh, if self.geom_mode == 2 { 1 } else { 0 }]);
                }
            }
            // what a tap on this box does: the bridge's or the scripts' action (data-h3), or
            // just the element itself for the page's scripts (data-j)
            if st.inert {
                // pointer-events: none: taps pass through to what is under it
            } else if let Some(h3) = b.attr("data-h3") {
                if !h3.is_empty() && !h3.contains("\"t\":\"form\"") {
                    self.h3.push((bx, y + mt - cx.scroll, outer, bh, h3.to_string(), box_label(b)));
                }
            } else if let Some(j) = b.attr("data-j") {
                if !j.is_empty() && j.bytes().all(|c| c.is_ascii_digit()) {
                    self.h3.push((bx, y + mt - cx.scroll, outer, bh, format!("{{\"js\":\"{}\"}}", j), String::new()));
                }
            }
            if mine.iter().any(|a| !goes_under(a)) {
                let c0 = abs_clip(cx.cv);
                for a in mine.iter() {
                    if !goes_under(*a) {
                        self.place_abs(cx, a, bx + bl, y + mt + bt + shift, outer - bl - br, bh - bt - bb, inner_under);
                    }
                }
                cx.cv.restore_clip(c0);
            }
            self.persp = persp_in;
        }
        self.ex = exact;
        (mt + bh + mb, mt, mb)
    }

    /// A transformed box drawn: flat on a layer twice (over black, then over white: what it
    /// covers, and how much, is the difference), then each pixel of the page it lands on taken
    /// from the layer through the inverse of its matrix (bilinear), as a browser composites a
    /// transformed layer; a box larger than the screen (a room's wall) a screen-sized part at a
    /// time. What it leaves to be tapped and its boxes are moved with it. False when its
    /// transform cannot be made a matrix (it is then drawn as it is).
    /// In 3D (transform-style: preserve-3d, see Ctx3d): in3d, its parent is a preserve-3d box of
    /// the context being drawn, so it is one of the context's planes: drawn in its parent's
    /// second drawing, laid onto the context's screen through the whole matrix, nearer in front;
    /// p3d, it is a preserve-3d box: its turned children are planes of the context it is in, or
    /// of the one it begins (its own layer behind them where they meet).
    #[allow(clippy::too_many_arguments)]
    /// A box's drop shadow laid on the page (filter: drop-shadow, x, y, blur in CSS px, colour):
    /// the box drawn twice over the rows it covers and a little past them (its shadow's reach),
    /// over black and over white, what is left behind only its pixels; how much of each pixel it
    /// covers, blurred by a Gaussian of the blur as a browser blurs it (Skia's), moved by x,
    /// y and laid on the page in the shadow's colour. The rows are put back first.
    #[allow(clippy::too_many_arguments)]
    fn drop_shadow(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, cbw: i32, under: Rgba, min_box_h: i32, h: i32, ds: (f64, f64, f64, Rgba), again: &dyn Fn(&mut Layout)) {
        let s = sc();
        // its blur is the Gaussian's deviation itself (a box shadow's is twice it)
        let sigma = ds.2 * s;
        let reach = crate::text::blur_reach(sigma) as i32;
        let (dx, dy) = (round(ds.0 * s), round(ds.1 * s));
        let pad = round(16.0 * s).max(reach + dy.abs() + 2);
        let sw = scr_w();
        let rows = (cx.cv.px.len() / sw.max(1) as usize) as i32;
        let top = (y - cx.scroll - pad).clamp(0, rows);
        let bot = (y - cx.scroll + h + pad).clamp(0, rows);
        let (lo, hi) = ((top * sw) as usize, (bot * sw) as usize);
        if hi <= lo {
            return;
        }
        let keep = cx.cv.px[lo..hi].to_vec();
        let mk = (self.hits.len(), self.h3.len(), self.cvs.len(), self.geom.rects.len(), self.geom.scrollers.len(), cx.hits.len(), boxes_len());
        let mut dark: Vec<u32> = Vec::new();
        for pass in 0..2 {
            cx.cv.px[lo..hi].fill(if pass == 0 { 0 } else { 0xFF_FFFF });
            again(self);
            self.block(cx, b, x, y, cbw, under, min_box_h);
            self.hits.truncate(mk.0);
            self.h3.truncate(mk.1);
            self.cvs.truncate(mk.2);
            self.geom.rects.truncate(mk.3);
            self.geom.scrollers.truncate(mk.4);
            cx.hits.truncate(mk.5);
            boxes_truncate(mk.6);
            if pass == 0 {
                dark = cx.cv.px[lo..hi].to_vec();
            }
        }
        // how much of each pixel the box covers (what over black and over white leave)
        let w = sw as usize;
        let n = hi - lo;
        let mut cov = vec![0u32; n];
        let (mut u0, mut v0, mut u1, mut v1) = (usize::MAX, usize::MAX, 0usize, 0usize);
        for i in 0..n {
            let (d, l) = (dark[i], cx.cv.px[lo + i]);
            let mut gap = 255i32;
            for sh in [16u32, 8, 0] {
                gap = gap.min(((l >> sh) & 255) as i32 - ((d >> sh) & 255) as i32);
            }
            let a = (255 - gap).clamp(0, 255) as u32;
            if a > 0 {
                cov[i] = a;
                let (u, v) = (i % w, i / w);
                u0 = u0.min(u);
                u1 = u1.max(u);
                v0 = v0.min(v);
                v1 = v1.max(v);
            }
        }
        cx.cv.px[lo..hi].copy_from_slice(&keep);
        if u0 == usize::MAX {
            return;
        }
        let r = reach as usize;
        let (mw, mh) = (u1 - u0 + 1 + 2 * r, v1 - v0 + 1 + 2 * r);
        let mut m = vec![0u32; mw * mh];
        for v in v0..=v1 {
            for u in u0..=u1 {
                m[(v - v0 + r) * mw + u - u0 + r] = cov[v * w + u];
            }
        }
        if mw * mh <= 4_000_000 {
            crate::text::mask_blur(&mut m, mw, mh, sigma);
        }
        let c = ((ds.3 .0.clamp(0, 255) as u32) << 16) | ((ds.3 .1.clamp(0, 255) as u32) << 8) | (ds.3 .2.clamp(0, 255) as u32);
        let ca = round(ds.3 .3 * 255.0).clamp(0, 255) as u32;
        let (ox, oy) = (u0 as i32 - reach + dx, top + v0 as i32 - reach + dy);
        for my in 0..mh {
            for mx in 0..mw {
                let v = m[my * mw + mx];
                if v == 0 {
                    continue;
                }
                let al = (v * ca + 127) / 255;
                if al != 0 {
                    cx.cv.blend(ox + mx as i32, oy + my as i32, c, al);
                }
            }
        }
    }

    fn turned(&mut self, cx: &mut Ctx, b: &LBox, x: i32, y: i32, cbw: i32, under: Rgba, min_box_h: i32, bbox: (i32, i32, i32, i32), persp: Option<(f64, f64, f64)>, in3d: bool, p3d: bool, again: &dyn Fn(&mut Layout)) -> bool {
        use crate::xform::{det3, invert3, len_of, map3, mul, perspective, plane, translate};
        let st = &b.st;
        let s = sc();
        // a plane of the 3D context being drawn waits for its parent's second drawing
        let lifted = in3d && self.c3.is_some();
        if lifted && self.c3.as_ref().map(|c| c.quiet).unwrap_or(false) {
            return true;
        }
        let (bx, by, bw, bh) = bbox;
        let (w, h) = (bw as f64, bh as f64);
        let Some(mt) = crate::xform::matrix_of(&st.tf, w, h, s) else { return false };
        let (ox, oy, oz) = match st.tfo {
            Some((a, c, z)) => (len_of(a, w, s), len_of(c, h, s), z * s),
            None => (w / 2.0, h / 2.0, 0.0),
        };
        let sw = scr_w();
        let n = cx.cv.px.len();
        let rows = ((n / sw.max(1) as usize) as i32).min(scr_h());
        // the box's own corner to the screen: about its origin, its matrix, onto the page, in its
        // parent's perspective, less the page's scroll; a plane of a 3D context then through its
        // parent's layer's whole matrix (the context's perspective is in that)
        let mut base = translate(-ox, -oy, -oz);
        base = mul(&mt, &base);
        base = mul(&translate(ox, oy, oz), &base);
        base = mul(&translate(bx as f64, by as f64, 0.0), &base);
        if !lifted {
            if let Some((ex, ey, d)) = persp {
                base = mul(&translate(-ex, -ey, 0.0), &base);
                base = mul(&perspective(d), &base);
                base = mul(&translate(ex, ey, 0.0), &base);
            }
        }
        base = mul(&translate(0.0, -(cx.scroll as f64), 0.0), &base);
        if lifted {
            base = mul(&self.c3.as_ref().map(|c| c.g).unwrap_or_else(crate::xform::ident), &base);
        }
        let hb = plane(&base);
        // its own layer shows where it is in front of the eye (a corner or its middle), not edge
        // on, and with backface-visibility: hidden only with its front to the eye
        let front = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h), (w / 2.0, h / 2.0)].iter().any(|&(cu, cv)| map3(&hb, cu, cv).2 > 0.0);
        let own = invert3(&hb).is_some() && front && !(st.bfh && det3(&hb) < 0.0);
        let starts = p3d && !lifted;
        if !own && !p3d {
            return true;
        }
        // the layer: the screen's size, the box in its middle at least 24 px in from its edges
        // (what hangs out of it is drawn too); a box larger than that, in parts the layer's size
        // from 24 px before its corner
        let pad = round(24.0 * s);
        let whole = bw + 2 * pad <= sw && bh + 2 * pad <= rows;
        let (padx, pady) = if whole { (((sw - bw) / 2).max(pad), ((rows - bh) / 2).max(pad)) } else { (pad, pad) };
        let (nx, ny) = if whole { (1, 1) } else { ((bw + 2 * pad + sw - 1) / sw, (bh + 2 * pad + rows - 1) / rows) };
        let clip0 = cx.cv.get_clip();
        let scroll0 = cx.scroll;
        let marks = (self.hits.len(), self.h3.len(), self.cvs.len(), self.geom.rects.len(), self.geom.scrollers.len(), cx.hits.len(), boxes_len());
        // a box that begins a 3D context keeps the screen and a depth at each pixel while it is
        // drawn (a context it is drawn in waits: the new one is flat in it)
        let outer = if starts { self.c3.take() } else { None };
        if starts {
            let page = std::mem::take(&mut cx.cv.px);
            self.c3 = Some(Box::new(Ctx3d { page, depth: vec![f32::NEG_INFINITY; n], g: mul(&base, &translate(-(padx as f64), -(pady as f64), 0.0)), scroll0, clip: clip0, quiet: true, done: Vec::new() }));
        }
        // a preserve-3d plane of a context: its children through its own layer's matrix
        let g0 = if p3d && lifted { self.c3.as_mut().map(|c| std::mem::replace(&mut c.g, mul(&base, &translate(-(padx as f64), -(pady as f64), 0.0)))) } else { None };
        let clip = if lifted || starts { self.c3.as_ref().map(|c| c.clip).unwrap_or(clip0) } else { clip0 };
        let top = if lifted { self.c3.as_ref().map(|c| c.scroll0).unwrap_or(scroll0) } else { scroll0 };
        let mut first: Option<([f64; 9], i32)> = None;
        for tj in 0..ny {
            for ti in 0..nx {
                // this part: the box's corner where on the layer
                let (cu, cv) = (padx - ti * sw, pady - tj * rows);
                let h4 = mul(&base, &translate(-(cu as f64), -(cv as f64), 0.0));
                let hp = plane(&h4);
                let lx = x - bx + cu;
                let lift = by - cv;
                let firstpart = ti == 0 && tj == 0;
                let mk = (self.hits.len(), self.h3.len(), self.cvs.len(), self.geom.rects.len(), self.geom.scrollers.len(), cx.hits.len(), boxes_len());
                cx.scroll = lift;
                cx.cv.set_clip(0, 0, sw, rows);
                let saved = std::mem::replace(&mut cx.cv.px, vec![0u32; n]);
                if p3d {
                    if let Some(c) = self.c3.as_mut() {
                        c.quiet = true;
                    }
                }
                again(self);
                self.tf_off = true;
                self.block(cx, b, lx, y, cbw, under, min_box_h);
                // the first drawing leaves nothing behind but its pixels
                self.hits.truncate(mk.0);
                self.h3.truncate(mk.1);
                self.cvs.truncate(mk.2);
                self.geom.rects.truncate(mk.3);
                self.geom.scrollers.truncate(mk.4);
                cx.hits.truncate(mk.5);
                boxes_truncate(mk.6);
                let dark = std::mem::replace(&mut cx.cv.px, vec![0xFF_FFFFu32; n]);
                // the second drawing of its first part: its planes are drawn now, onto the
                // context's screen, and what it leaves is kept; the other parts only its pixels
                if p3d {
                    if let Some(c) = self.c3.as_mut() {
                        c.quiet = !firstpart;
                    }
                }
                again(self);
                self.tf_off = true;
                self.block(cx, b, lx, y, cbw, under, min_box_h);
                if !firstpart {
                    self.hits.truncate(mk.0);
                    self.h3.truncate(mk.1);
                    self.cvs.truncate(mk.2);
                    self.geom.rects.truncate(mk.3);
                    self.geom.scrollers.truncate(mk.4);
                    cx.hits.truncate(mk.5);
                    boxes_truncate(mk.6);
                } else {
                    first = Some((hp, lift));
                }
                let light = std::mem::replace(&mut cx.cv.px, saved);
                cx.scroll = scroll0;
                cx.cv.restore_clip(clip0);
                if own {
                    let tgt_c3 = lifted || starts;
                    lay_layer(cx, self.c3.as_deref_mut().filter(|_| tgt_c3), &dark, &light, &h4, sw, rows, clip, p3d);
                }
            }
        }
        if p3d {
            if let Some(c) = self.c3.as_mut() {
                c.quiet = false;
            }
        }
        // the context it began, ended: the screen back, the one it is drawn in again
        let mine = if starts { self.c3.take() } else { None };
        let done: Vec<[(usize, usize); 5]> = match (&mine, lifted) {
            (Some(c), _) => c.done.clone(),
            (None, true) => self.c3.as_ref().map(|c| c.done.clone()).unwrap_or_default(),
            _ => Vec::new(),
        };
        if let Some(mut c) = mine {
            cx.cv.px = std::mem::take(&mut c.page);
            self.c3 = outer;
        }
        if let (Some(g), Some(c)) = (g0, self.c3.as_mut()) {
            c.g = g;
        }
        // what it leaves to be tapped and its boxes, where the layer's rectangles land (none where
        // its own layer does not show); what its planes left already lands where they are
        let Some((hp, lift)) = first else { return true };
        let skip = |a: usize, k: usize| done.iter().any(|r| k >= r[a].0 && k < r[a].1);
        let land = |x0: i32, y0: i32, rw: i32, rh: i32| -> (i32, i32, i32, i32) {
            if !own {
                return (0, 0, 0, 0);
            }
            let mut lo = (f64::MAX, f64::MAX);
            let mut hi = (f64::MIN, f64::MIN);
            for (u, v) in [(x0, y0), (x0 + rw, y0), (x0, y0 + rh), (x0 + rw, y0 + rh)] {
                let (px_, py_, _) = map3(&hp, u as f64, v as f64);
                lo = (lo.0.min(px_), lo.1.min(py_));
                hi = (hi.0.max(px_), hi.1.max(py_));
            }
            let (l, t) = ((lo.0 + 0.5).floor() as i32, (lo.1 + 0.5).floor() as i32);
            (l, t, (hi.0 + 0.5).floor() as i32 - l, (hi.1 + 0.5).floor() as i32 - t)
        };
        for k in marks.0..self.hits.len() {
            if skip(0, k) {
                continue;
            }
            let e = &mut self.hits[k];
            let (l, t, rw, rh) = land(e.0, e.1 - lift, e.2, e.3);
            *e = (l, t + top, rw, rh, std::mem::take(&mut e.4), std::mem::take(&mut e.5));
        }
        for k in marks.1..self.h3.len() {
            if skip(1, k) {
                continue;
            }
            let e = &mut self.h3[k];
            let (l, t, rw, rh) = land(e.0, e.1, e.2, e.3);
            e.0 = l;
            e.1 = t;
            e.2 = rw;
            e.3 = rh;
        }
        let mut k = marks.3;
        while k + 6 <= self.geom.rects.len() {
            if !skip(2, k) {
                let r = &mut self.geom.rects[k..k + 6];
                let (l, t, rw, rh) = land(r[1], r[2], r[3], r[4]);
                r[1] = l;
                r[2] = t;
                r[3] = rw;
                r[4] = rh;
            }
            k += 6;
        }
        for (j, hh) in cx.hits.iter_mut().enumerate().skip(marks.5) {
            if skip(3, j) {
                continue;
            }
            let (l, t, rw, rh) = land(hh.x, hh.y, hh.w, hh.h);
            hh.x = l;
            hh.y = t;
            hh.w = rw;
            hh.h = rh;
        }
        boxes_remap(marks.6, &|j| skip(4, j), &|x0, y0, rw, rh| {
            let (l, t, w2, h2) = land(x0, y0 - lift, rw, rh);
            (l, t + top, w2, h2)
        });
        // a plane of a context: all it leaves now lands where it is
        if lifted {
            let ends = [(marks.0, self.hits.len()), (marks.1, self.h3.len()), (marks.3, self.geom.rects.len()), (marks.5, cx.hits.len()), (marks.6, boxes_len())];
            if let Some(c) = self.c3.as_mut() {
                c.done.push(ends);
            }
        }
        true
    }
}

/// A layer drawn twice (dark: over black, light: over white) laid through a plane's matrix h4
/// (its pixels to the screen's) onto the screen, or onto a 3D context's screen where it is nearer
/// the eye than what is drawn there (p3d: a preserve-3d box's own layer, behind its planes where
/// they meet): each pixel inside the clip taken from the layer through the inverse (bilinear),
/// its colour premultiplied and how much it covers, channel by channel.
#[allow(clippy::too_many_arguments)]
fn lay_layer(cx: &mut Ctx, c3: Option<&mut Ctx3d>, dark: &[u32], light: &[u32], h4: &crate::xform::M4, sw: i32, rows: i32, clip: (i32, i32, i32, i32), p3d: bool) {
    use crate::xform::{invert3, map3, plane};
    let hp = plane(h4);
    let Some(inv) = invert3(&hp) else { return };
    // where on the layer anything was drawn
    let (mut u0, mut v0, mut u1, mut v1) = (i32::MAX, i32::MAX, -1, -1);
    for v in 0..rows {
        let row = (v * sw) as usize;
        for u in 0..sw {
            let i = row + u as usize;
            if dark[i] != 0 || light[i] != 0xFF_FFFF {
                u0 = u0.min(u);
                u1 = u1.max(u);
                v0 = v0.min(v);
                v1 = v1.max(v);
            }
        }
    }
    if u1 < 0 {
        return;
    }
    // the rows and columns that lands on, inside what may be drawn
    let mut lo = (f64::MAX, f64::MAX);
    let mut hi = (f64::MIN, f64::MIN);
    for (u, v) in [(u0, v0), (u1 + 1, v0), (u0, v1 + 1), (u1 + 1, v1 + 1)] {
        let (px_, py_, pw_) = map3(&hp, u as f64, v as f64);
        if pw_ <= 0.0 {
            // part of it behind the eye: all of the screen may show it
            lo = (0.0, 0.0);
            hi = (sw as f64, rows as f64);
            break;
        }
        lo = (lo.0.min(px_), lo.1.min(py_));
        hi = (hi.0.max(px_), hi.1.max(py_));
    }
    let x0 = (lo.0.floor() as i32 - 1).max(clip.0).max(0);
    let y0 = (lo.1.floor() as i32 - 1).max(clip.1).max(0);
    let x1 = (hi.0.ceil() as i32 + 1).min(clip.2).min(sw);
    let y1 = (hi.1.ceil() as i32 + 1).min(clip.3).min(rows);
    let at = |u: i32, v: i32| -> [f64; 6] {
        if u < u0 || v < v0 || u > u1 || v > v1 {
            return [0.0; 6];
        }
        let i = (v * sw + u) as usize;
        let (d, l) = (dark[i], light[i]);
        let mut o = [0.0; 6];
        for (c, sh) in [16u32, 8, 0].iter().enumerate() {
            let dc = ((d >> sh) & 255) as i32;
            let lc = ((l >> sh) & 255) as i32;
            o[c] = dc as f64;
            o[3 + c] = (255 - (lc - dc)).clamp(0, 255) as f64;
        }
        o
    };
    let (tgt, mut dep): (&mut Vec<u32>, Option<&mut Vec<f32>>) = match c3 {
        Some(c) => (&mut c.page, Some(&mut c.depth)),
        None => (&mut cx.cv.px, None),
    };
    // the layer at a point (bilinear), none behind the eye or off what was drawn
    let sample = |u: f64, v: f64| -> Option<[f64; 6]> {
        if hp[6] * u + hp[7] * v + hp[8] <= 0.0 {
            return None;
        }
        let (su, sv) = (u - 0.5, v - 0.5);
        if su < (u0 - 1) as f64 || sv < (v0 - 1) as f64 || su >= (u1 + 1) as f64 || sv >= (v1 + 1) as f64 {
            return None;
        }
        let (iu, iv) = (su.floor(), sv.floor());
        let (fu, fv) = (su - iu, sv - iv);
        let (iu, iv) = (iu as i32, iv as i32);
        let q = [at(iu, iv), at(iu + 1, iv), at(iu, iv + 1), at(iu + 1, iv + 1)];
        let wt = [(1.0 - fu) * (1.0 - fv), fu * (1.0 - fv), (1.0 - fu) * fv, fu * fv];
        let mut acc = [0.0; 6];
        for (k, qq) in q.iter().enumerate() {
            for c in 0..6 {
                acc[c] += qq[c] * wt[k];
            }
        }
        Some(acc)
    };
    for yy in y0..y1 {
        for xx in x0..x1 {
            // one point of the layer at the pixel's centre, as Chromium samples a turned layer
            // (a far wall's thin lines break into dots in both)
            let (u, v, _) = map3(&inv, xx as f64 + 0.5, yy as f64 + 0.5);
            let Some(acc) = sample(u, v) else { continue };
            if acc[3] + acc[4] + acc[5] <= 0.0 {
                continue;
            }
            let i = (yy * sw + xx) as usize;
            if let Some(dp) = dep.as_mut() {
                // its depth there (larger: nearer the eye); drawn when nearer, and where it covers
                // most of the pixel that depth kept
                let z = (h4[2] * u + h4[6] * v + h4[14]) as f32;
                let d0 = dp[i];
                if if p3d { z <= d0 + 0.05 } else { z < d0 - 0.05 } {
                    continue;
                }
                if acc[3] + acc[4] + acc[5] >= 382.5 {
                    dp[i] = z;
                }
            }
            let d = tgt[i];
            let mut out = 0u32;
            for (c, sh) in [16u32, 8, 0].iter().enumerate() {
                let dc = ((d >> sh) & 255) as f64;
                let v = (acc[c] + dc * (255.0 - acc[3 + c]) / 255.0 + 0.5).floor().clamp(0.0, 255.0) as u32;
                out |= v << sh;
            }
            tgt[i] = out;
        }
    }
}

/// A canvas's own size in CSS px from its width and height attributes (300 by 150 when not
/// given or not a number).
/// A block's line of text as a node's style: text_st, and the block's own face and line height,
/// the least each of its lines is however small the words on it (a browser's line box stands on
/// its block's "strut"). Model: face_st.
fn face_st(b: &LBox) -> Value {
    let mut st: Vec<(String, Value)> = match text_st(b, true) {
        Value::Obj(o) => o,
        _ => Vec::new(),
    };
    st.push(("fz".to_string(), Value::Int(fz_of(&b.st) as i64)));
    if b.st.font_weight >= 600 {
        st.push(("fw".to_string(), Value::Int(700)));
    }
    if b.st.ff != 0 {
        st.push(("ff".to_string(), Value::Int(b.st.ff as i64)));
    }
    if b.st.italic {
        st.push(("it".to_string(), Value::Int(1)));
    }
    if lh64(&b.st) > 0 {
        st.push(("slq".to_string(), Value::Int(lh64(&b.st) as i64)));
    }
    Value::Obj(st)
}

/// How a paragraph of a box's text is set: its alignment (centre, right), and whether a word
/// too long for its line is kept whole ("kw": it runs past the end, as a browser keeps it unless
/// the page lets words be cut: overflow-wrap, word-break).
fn text_st(b: &LBox, align: bool) -> Value {
    let mut st: Vec<(&str, Value)> = Vec::new();
    if align {
        if let Some(ta) = b.st.text_align.as_deref() {
            if ta == "center" || ta == "right" {
                st.push(("ta", Value::Str(ta.to_string())));
            }
        }
    }
    if !b.st.wrap_any {
        st.push(("kw", Value::Int(1)));
    }
    json::obj(st)
}

/// A frame's number as the page runtime gives it (data-cv "f" and digits): an iframe the
/// engine shows a page in. A canvas's number is digits only.
pub fn frame_id(v: &str) -> bool {
    v.len() > 1 && v.len() <= 12 && v.starts_with('f') && v[1..].bytes().all(|c| c.is_ascii_digit())
}

/// An audio element's controls as Chromium draws them, in its box on the screen (x, y, w, h;
/// hf its exact height). Measured there (its shadow boxes read over the DevTools protocol at
/// four scales, its pixels at three, 2026-12-07): a pill of #f1f3f4 54 px high (the box's
/// height when lower, at its bottom when higher), all of it set from the pixel nearest where the
/// box is exactly (frac px below y), as the browser sets what a box like this holds; across it, from 10 px in, the play button,
/// the time played and its length (14 px text 5 and 4 px after what is before them), the
/// timeline (what is left, its own 16 px either side of a 4 px track), the mute button and the
/// menu button: 32 px buttons, 20 px icons in their middles. The narrower the box, the fewer:
/// no length under 211 px across, no time played under 175, no mute button under 143, no play
/// button under 100. Nothing plays here, so they are drawn as the browser shows them before
/// anything has loaded: "0:00 / 0:00", the play and mute buttons grey.
fn draw_audio(cv: &mut Canvas, x: i32, y: i32, w: i32, h: i32, hf: f64, frac: f64) {
    let s = sc();
    let wf = w as f64;
    // what fits is decided on its width in px of the page
    let wc = wf / s;
    let y = round(y as f64 + frac);
    let ph = hf.min(54.0 * s);
    let top = (hf - ph).max(0.0);
    let pt = y + round(top);
    let pill = (y + h - pt).max(1);
    cv.round_rect(x, pt, w, pill, pill / 2, 0xF1F3F4);
    let mid = y as f64 + top + ph / 2.0;
    let (play, mute, now, len) = (wc >= 100.0, wc >= 143.0, wc >= 175.0, wc >= 211.0);
    let f = fr(crate::text::kind_for(false, 0, false), round(14.0 * s * 64.0));
    let wide = |t: &str| crate::text::width64(t, f, 0) as f64 / 64.0;
    let btn = 32.0 * s;
    let x0 = x as f64;
    let clip = (x, y, w, h);
    let mut at = 10.0 * s;
    let play_x = at;
    if play {
        at += btn;
    }
    let now_x = at + 5.0 * s;
    if now {
        at = now_x + wide("0:00");
    }
    let len_x = at + 4.0 * s;
    if len {
        at = len_x + wide("/ 0:00");
    }
    let track_x = at + 16.0 * s;
    let track = (wf - 10.0 * s - if mute { 2.0 * btn } else { btn } - at - 32.0 * s).max(0.0);
    at += 32.0 * s + track;
    let mute_x = at;
    if mute {
        at += btn;
    }
    // with no play button the menu button keeps to the right end
    let menu_x = if play { at } else { at.min(wf - 26.0 * s) };
    // the icons (Material's play_arrow, volume_up and more_vert, 24 units across)
    let grey = 77.5 / 255.0;
    if play {
        audio_icon(cv, "M8 5v14l11-7z", x0 + play_x + 6.0 * s, mid - 10.0 * s, s, grey, clip);
    }
    let asc = crate::text::ascent(f);
    let base = (mid + (asc - crate::text::descent(f)) as f64 / 2.0).floor() as i32;
    if now {
        cv.text("0:00", round(x0 + now_x), base - asc, f, 0x202020);
    }
    if len {
        cv.text("/ 0:00", round(x0 + len_x), base - asc, f, 0x202020);
    }
    if track > 0.0 {
        let (l, r) = (round(x0 + track_x), round(x0 + track_x + track));
        let (t, b) = (round(mid - 2.0 * s), round(mid + 2.0 * s));
        if r > l && b > t {
            cv.round_rect(l, t, r - l, b - t, round(2.0 * s).min((r - l) / 2), 0xC0C2C3);
        }
    }
    if mute {
        audio_icon(cv, "M3 9v6h4l5 5V4L7 9H3zm13.5 3c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02zM14 3.23v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c4.01-.91 7-4.49 7-8.77s-2.99-7.86-7-8.77z", x0 + mute_x + 6.0 * s, mid - 10.0 * s, s, grey, clip);
    }
    audio_icon(cv, "M12 8c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm0 2c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm0 6c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2z", x0 + menu_x + 6.0 * s, mid - 10.0 * s, s, 1.0, clip);
}

/// A textarea's resize grip as Chromium paints it in its corner: a long and a short diagonal at
/// 45 degrees, each a dark line (black, 60%) and a light one beside it (white, 60%), as wide as a
/// pixel of the page is on the screen (rounded up), not smoothed, with square ends; where each
/// lies measured on Chromium's own at the panel's 1.3 scale (other scales in proportion).
/// right, bottom: where the box's inside ends.
fn draw_grip(cv: &mut Canvas, right: i32, bottom: i32) {
    let s = sc();
    let k = |v: f64| (v * s / 1.3).round() as i32;
    let half = (s.ceil() / std::f64::consts::SQRT_2 + 1e-9).floor() as i32;
    // each line: its middle across (x + y from the corner's), its ends along (x - y), its colour;
    // the dark ones first, the light ones over them
    let lines = [(k(-16.0), k(-8.0), k(9.0), 0x00_0000u32), (k(-11.0), k(-3.0), k(4.0), 0x00_0000), (k(-14.0), k(-6.0), k(7.0), 0xFF_FFFF), (k(-9.0), k(-1.0), k(2.0), 0xFF_FFFF)];
    let span = k(20.0);
    for &(mid, lo, hi, col) in lines.iter() {
        for py in (bottom - span)..bottom {
            for px in (right - span)..right {
                let (v, u) = (px + py - (right + bottom), px - py - (right - bottom));
                if (v - mid).abs() <= half && u >= lo && u <= hi {
                    cv.blend(px, py, col, 153);
                }
            }
        }
    }
}

fn audio_icon(cv: &mut Canvas, d: &str, left: f64, top: f64, s: f64, a: f64, clip: (i32, i32, i32, i32)) {
    let k = 20.0 * s / 24.0;
    let polys: Vec<Vec<(f64, f64)>> = crate::svg::path_polys(d, k).into_iter().map(|(p, _)| p.into_iter().map(|(px, py)| (left + px * k, top + py * k)).collect()).collect();
    crate::svg::fill_polys(cv, &polys, (0, 0, 0), a, clip);
}

fn canvas_size(b: &LBox) -> (f64, f64) {
    fn num(v: Option<&str>, d: f64) -> f64 {
        let t = v.unwrap_or("").trim_start();
        let bytes = t.as_bytes();
        let mut end = 0;
        let mut dot = false;
        let mut i = 0;
        while i < bytes.len() {
            let c = bytes[i];
            if c.is_ascii_digit() {
                end = i + 1;
            } else if c == b'.' && !dot && i > 0 && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                dot = true;
            } else {
                break;
            }
            i += 1;
        }
        match t[..end].parse::<f64>() {
            Ok(n) if end > 0 => n.max(1.0),
            _ => d,
        }
    }
    (num(b.attr("width"), 300.0), num(b.attr("height"), 150.0))
}

fn num_attr(s: &str) -> Option<f64> {
    let t: String = s.trim().chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+').collect();
    t.parse::<f64>().ok()
}

thread_local! {
    /// when Some: every block box the drawing pass places, as the reference writes them
    static BOXES: std::cell::RefCell<Option<Vec<String>>> = std::cell::RefCell::new(None);
}

/// A flex container's items for measuring, as flex() makes them: each element child on its
/// own (inline or not), each run of loose text together, the white space between them and
/// what is out of the flow left out.
fn flex_groups(b: &LBox) -> Vec<Vec<&LBox>> {
    let mut out: Vec<Vec<&LBox>> = Vec::new();
    let mut pending: Vec<&LBox> = Vec::new();
    for k in b.kids.iter() {
        if out_of_flow(k) {
            continue;
        }
        if let Some(t) = &k.text {
            if !t.trim().is_empty() {
                pending.push(k);
            }
            continue;
        }
        if !pending.is_empty() {
            out.push(std::mem::take(&mut pending));
        }
        out.push(vec![k]);
    }
    if !pending.is_empty() {
        out.push(pending);
    }
    out
}

/// Start collecting the boxes the next layout places (the layout command's comparison).
pub fn boxes_start() {
    BOXES.with(|v| *v.borrow_mut() = Some(Vec::new()));
}

/// The boxes collected since boxes_start, one line each: tag#id x y width height.
pub fn boxes_take() -> Vec<String> {
    BOXES.with(|v| v.borrow_mut().take().unwrap_or_default())
}

/// How many boxes the list of boxes holds now (0 when none is kept).
fn boxes_len() -> usize {
    BOXES.with(|v| v.borrow().as_ref().map(|l| l.len()).unwrap_or(0))
}

fn boxes_truncate(n: usize) {
    BOXES.with(|v| {
        if let Some(l) = v.borrow_mut().as_mut() {
            l.truncate(n);
        }
    });
}

/// The boxes from the nth on, each moved where a transform lands its rectangle (those it skips
/// left as they are: already where they land).
fn boxes_remap(from: usize, skip: &dyn Fn(usize) -> bool, f: &dyn Fn(i32, i32, i32, i32) -> (i32, i32, i32, i32)) {
    BOXES.with(|v| {
        if let Some(l) = v.borrow_mut().as_mut() {
            for (j, e) in l.iter_mut().enumerate().skip(from) {
                if skip(j) {
                    continue;
                }
                let (head, tail) = match e.find(" n=") {
                    Some(k) => (e[..k].to_string(), e[k..].to_string()),
                    None => (e.clone(), String::new()),
                };
                let parts: Vec<&str> = head.rsplitn(5, ' ').collect();
                if parts.len() != 5 {
                    continue;
                }
                let num = |k: usize| parts[k].parse::<i32>().unwrap_or(0);
                let (x, y, w, h) = f(num(3), num(2), num(1), num(0));
                *e = format!("{} {} {} {} {}{}", parts[4], x, y, w, h, tail);
            }
        }
    });
}

fn box_line(b: &LBox, x: i32, y: i32, w: i32, h: i32) {
    BOXES.with(|v| {
        if let Some(list) = v.borrow_mut().as_mut() {
            let tag = b.tag.clone().unwrap_or_else(|| "anon".to_string());
            let ident = match (b.attr("id"), b.attr("class").and_then(|c| c.split_whitespace().next())) {
                (Some(id), _) if !id.is_empty() => format!("#{}", id),
                (_, Some(c)) => format!(".{}", c),
                _ => String::new(),
            };
            // a page whose elements are numbered (data-n: a comparison against a browser's own
            // boxes, element by element) says the number too
            let n = b.attr("data-n").map(|n| format!(" n={}", n)).unwrap_or_default();
            list.push(format!("{}{} {} {} {} {}{}", tag, ident, x, y, w, h, n));
        }
    });
}

// How far each sideways scroller has been scrolled (by its selector), set by page mode before
// it lays the page out; the notes, element places and canvases a layout leaves. Each thread
// that lays pages out has its own: the panel's thread and the layout thread.
thread_local! {
    static SCROLL_X: std::cell::RefCell<Vec<(String, i32)>> = const { std::cell::RefCell::new(Vec::new()) };
    static SQUEEZE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    static GEOM: std::cell::RefCell<Option<Geom>> = const { std::cell::RefCell::new(None) };
    static LAYERS: std::cell::RefCell<Vec<CvLayer>> = const { std::cell::RefCell::new(Vec::new()) };
    static BACKDROP: std::cell::RefCell<Option<Backdrop>> = const { std::cell::RefCell::new(None) };
}

pub fn set_scroll_x(v: &[(String, i32)]) {
    SCROLL_X.with(|g| *g.borrow_mut() = v.to_vec());
}

fn scroll_off(key: &str) -> i32 {
    scroll_at(key).unwrap_or(0)
}

/// How far a scroller has been scrolled, when it has been (else it is where it starts).
fn scroll_at(key: &str) -> Option<i32> {
    SCROLL_X.with(|g| g.borrow().iter().find(|e| e.0 == key).map(|e| e.1))
}

/// Where a row that scrolls sideways and settles on its items (scroll-snap-type x) starts,
/// unscrolled: on its first item that settles, that item's start, centre or end at the
/// scroller's own (within how far it scrolls), and for proximity only when that is within a
/// third of the scroller's width, as in a browser: a strip of tabs with 18px of padding starts
/// at its first tab, the padding scrolled out of sight. ext: (where that item sits along the
/// row, its width, its edge, how far the row reaches), from flex().
fn snap_start(kind: u8, ext: (i32, i32, u8, i32), pl: i32, pr: i32, cw: i32) -> i32 {
    let (fx, fw, al, reach) = ext;
    let pw = cw + pl + pr;
    let most = reach - cw;
    if most <= 0 {
        return 0;
    }
    let at = match al {
        1 => pl + fx,
        2 => pl + fx + fw / 2 - pw / 2,
        _ => pl + fx + fw - pw,
    }
    .clamp(0, most);
    if kind == 1 && at * 3 > pw {
        0
    } else {
        at
    }
}

/// Rows of boxes squeezed narrower than any content wants (4 or more side by side, each under
/// 100 px), noted while a page is drawn; page mode logs them so the CSS behind them is named.
fn note_squeeze(s: String) {
    SQUEEZE.with(|g| {
        let mut g = g.borrow_mut();
        if g.len() < 8 && !g.contains(&s) {
            g.push(s);
        }
    });
}

/// Text squeezed into a strip, noted the same way (up to six a page, whatever else is noted).
fn note_text(s: String) {
    SQUEEZE.with(|g| {
        let mut g = g.borrow_mut();
        if g.iter().filter(|x| x.starts_with("text ")).count() < 6 && !g.contains(&s) {
            g.push(s);
        }
    });
}

/// A box as the log names it in a chain: its selector, how it lays out its content, its width.
fn chain_entry(b: &LBox, outer: i32) -> String {
    let st = &b.st;
    let disp = st.display.clone().unwrap_or_else(|| "block".to_string());
    let how = if disp.ends_with("grid") {
        format!("grid {}", st.grid.clone().unwrap_or_default())
    } else if disp.ends_with("flex") {
        format!("flex {}", st.flex_direction)
    } else {
        disp
    };
    let mut e = format!("{} [{}] {} px", ident(b), how.trim(), outer);
    // the attributes that decide how a box shows or how the page fills it (a hidden mark, an
    // inline style, the names of its hx- and data- attributes)
    for (k, v) in b.attrs.iter() {
        if k == "style" && !v.is_empty() {
            let short: String = v.chars().take(48).collect();
            e.push_str(&format!(" style=\"{}\"", short));
        } else if k == "hidden" || k == "open" || k == "popover" || k.starts_with("hx-") || (k.starts_with("data-") && k != "data-j" && k != "data-h3" && k != "data-focus") {
            e.push_str(&format!(" [{}]", k));
        }
    }
    if let Some(p) = st.position.as_deref() {
        e.push_str(&format!(" {}", p));
    }
    if let Some(g) = &st.grid_col {
        e.push_str(&format!(" grid-column {}", g));
    }
    e
}

/// The squeezed rows noted since last asked.
pub fn take_notes() -> Vec<String> {
    SQUEEZE.with(|g| std::mem::take(&mut *g.borrow_mut()))
}

/// The name a scrolling box keeps its place under: on a page with scripts its own element's
/// number ("@12", which the scripts can name too: element.scrollTop), else its selector.
fn scroll_key(b: &LBox) -> String {
    match jid_of(b) {
        Some(j) => format!("@{}", j),
        None => ident(b),
    }
}

/// The number the page's scripts know this element by (page mode with JavaScript): its data-j,
/// or the "js" of its data-h3 when it has more to say there.
fn jid_of(b: &LBox) -> Option<i32> {
    if let Some(j) = b.attr("data-j") {
        if !j.is_empty() && j.len() < 10 && j.bytes().all(|c| c.is_ascii_digit()) {
            return j.parse().ok();
        }
    }
    let h3 = b.attr("data-h3")?;
    let at = h3.find("\"js\":\"")? + 6;
    let rest = &h3[at..];
    let end = rest.find('"')?;
    let j = &rest[..end];
    if !j.is_empty() && j.len() < 10 && j.bytes().all(|c| c.is_ascii_digit()) {
        j.parse().ok()
    } else {
        None
    }
}

/// Where a page's elements are, for its scripts (the page's own picture; what is pinned to the
/// screen against the view): panel px.
#[derive(Clone, Debug, Default)]
pub struct Geom {
    /// id, x, y, w, h, pinned (1 or 0), six numbers an element
    pub rects: Vec<i32>,
    /// id, how far it can scroll sideways, and down, how far it is scrolled sideways, and down
    pub scrollers: Vec<i32>,
    /// the page's whole height
    pub total: i32,
}

impl Geom {
    /// What dom.js's __h3_geom reads: the scale, the page's scroll and height, the boxes.
    pub fn json(&self, scroll_y: i32) -> String {
        let join = |v: &[i32]| v.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        format!("{{\"sc\":{},\"sy\":{},\"h\":{},\"r\":[{}],\"s\":[{}]}}", sc(), scroll_y, self.total, join(&self.rects), join(&self.scrollers))
    }

    /// How far the box with this number can scroll: (sideways, down), when it scrolls at all.
    pub fn reach(&self, id: i32) -> Option<(i32, i32)> {
        self.scrollers.chunks(5).find(|c| c.len() == 5 && c[0] == id).map(|c| (c[1], c[2]))
    }
}


/// The geometry of the page render_page drew last (once).
pub fn take_geom() -> Option<Geom> {
    GEOM.with(|g| g.borrow_mut().take())
}

/// A box as a selector names it: tag#id.class.class
fn ident(b: &LBox) -> String {
    let mut s = b.tag.clone().unwrap_or_else(|| "?".to_string());
    for (k, v) in b.attrs.iter() {
        if k == "id" && !v.is_empty() {
            s.push('#');
            s.push_str(v);
        }
    }
    for (k, v) in b.attrs.iter() {
        if k == "class" {
            for c in v.split_whitespace().take(3) {
                s.push('.');
                s.push_str(c);
            }
        }
    }
    s
}

/// A box's own text, short (a control's label for taps and scripts).
fn box_label(b: &LBox) -> String {
    fn gather(b: &LBox, out: &mut String) {
        if out.len() > 80 {
            return;
        }
        if let Some(t) = &b.text {
            out.push_str(t);
            out.push(' ');
        }
        for k in &b.kids {
            gather(k, out);
        }
    }
    let mut s = String::new();
    gather(b, &mut s);
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    t.chars().take(40).collect()
}

fn page_html_el<'a>(el: &'a El, idx: &mut usize) -> Option<(&'a El, usize)> {
    if el.tag == "html" {
        return Some((el, *idx));
    }
    *idx += 1;
    for k in &el.kids {
        if let Node::El(e) = k {
            if let Some(found) = page_html_el(e, idx) {
                return Some(found);
            }
        }
    }
    None
}

/// The app's real page laid out at `width`, for the native view's page node: the picture
/// (width x height), its height, and its controls with their actions (x, y, w, h, data-h3,
/// label). The same layout as render_png, at any width.
pub fn render_page(doc: &crate::html::Doc, width: i32, static_dirs: &[(String, String)], view_h: i32) -> (Canvas, i32, Vec<(i32, i32, i32, i32, String, String)>, Option<Pinned>) {
    let width = width.max(1);
    let view_h = view_h.max(1).min(4096);
    let _wide = crate::gfx::SizeSwap::to(width, scr_h());
    let dom = css::index(&doc.root);
    // the page's viewport is the part of the screen it has (under the engine's bar), as a
    // browser's is the part under its own: its vh and its media queries' heights
    let panel = Panel { w: scr_w() as f64, h: view_h as f64 };
    let read = |h: &str| css::read_static(h, static_dirs);
    let sheets = css::page_sheets(&dom, &doc.root, &panel, &read);
    let styler = Styler::new(&sheets, &panel);
    let styles = styler.compute_all(&dom, &panel);
    if styler.cut.get() {
        eprintln!("engine: page styles cut short: more selector work than a page may take ({} rules, {} elements); the rest in the browser's own style", styler.rules.len(), dom.nodes.len());
    }
    let theme: &'static Theme = &THEMES[0];
    let mut page_bg: Rgba = ((theme.bg >> 16) as i32 & 255, (theme.bg >> 8) as i32 & 255, theme.bg as i32 & 255, 1.0);
    if crate::browse::sid_of(static_dirs).is_some() {
        // a web page: the canvas takes html's background, else body's, else white paper
        let find = |tag: &str| dom.nodes.iter().enumerate().find(|(i, r)| r.tag == tag && *i < styles.len()).and_then(|(i, _)| styles[i].bg);
        page_bg = match find("html").or_else(|| find("body")) {
            Some(c) => over(c, (255, 255, 255, 1.0)),
            None => (255, 255, 255, 1.0),
        };
    } else {
        for (i, rec) in dom.nodes.iter().enumerate() {
            if (rec.tag == "html" || rec.tag == "body") && i < styles.len() {
                if let Some(c) = styles[i].bg {
                    page_bg = over(c, (0, 0, 0, 1.0));
                }
            }
        }
    }
    // the browser's dark canvas where html's color-scheme is dark and the page gives it no colour
    let own_bg = dom.nodes.iter().enumerate().any(|(i, r)| (r.tag == "html" || r.tag == "body") && i < styles.len() && styles[i].bg.is_some());
    if !own_bg && dom.nodes.iter().enumerate().any(|(i, r)| r.tag == "html" && i < styles.len() && styles[i].dark) {
        page_bg = (18, 18, 18, 1.0);
    }
    sprites_from(doc, static_dirs);
    let mut at = 0usize;
    let (html_el, html_idx) = page_html_el(&doc.root, &mut at).unwrap_or((&doc.root, 0));
    let mut idx = html_idx;
    let mut count = 0usize;
    let mut root = build(html_el, &styles, &mut idx, &mut count);
    if let Some(r) = root.as_mut() {
        let mut serial = 0usize;
        number_out_of_flow(r, &mut serial);
    }
    let st = State::default();
    let bg = pack(page_bg, (0, 0, 0, 1.0));
    let mut lay = Layout::new(static_dirs);
    lay.view_h = view_h;
    let total = {
        let mut probe = Canvas::new(bg);
        let mut cx = Ctx { cv: &mut probe, t: theme, st: &st, draw: false, hits: Vec::new(), scroll: 0, bg, fg: theme.text, styled: true };
        root.as_ref().map(|r| lay.block(&mut cx, r, 0, 0, width, page_bg, 0).0).unwrap_or(0)
    };
    let h = total.max(1).min(16000);
    // html's or body's background fixed to the screen (background-attachment: fixed): drawn
    // once at the screen's size, the page drawn without it (over black, then over white: how
    // much of it each pixel lets through), and the view lays the page over it wherever the page
    // is scrolled to, as a browser keeps it still behind the page
    let back_rgb = match &root {
        Some(r) if fixed_root(r) => Some(backdrop_of(&mut lay, r, width, view_h, theme, &st, bg)),
        _ => None,
    };
    let _tall = crate::gfx::SizeSwap::to(width, h);
    let mut cv = Canvas::new(if back_rgb.is_some() { 0 } else { bg });
    lay.root_back = back_rgb.is_some();
    lay.h3.clear();
    lay.geom = Geom { rects: Vec::new(), scrollers: Vec::new(), total: h };
    lay.geom_mode = 1;
    lay.cvs.clear();
    lay.cv_mode = 1;
    page_pass(&mut lay, &mut cv, &root, theme, &st, bg, width, view_h, page_bg);
    let hits = std::mem::take(&mut lay.h3);
    lay.geom_mode = 0;
    lay.cv_mode = 0;
    let back = back_rgb.map(|rgb| {
        let mut light = Canvas::new(0x00ff_ffff);
        page_pass(&mut lay, &mut light, &root, theme, &st, bg, width, view_h, page_bg);
        lay.h3.clear();
        let a: Vec<u8> = cv.px.iter().zip(light.px.iter()).map(|(d, l)| 255 - cover_gap(*d, *l) as u8).collect();
        Backdrop { rgb, h: view_h, a }
    });
    // the page's canvases: where the picture is no longer what was under one, the page drew
    // over it. Two more passes over those parts (each canvas's box started black, then white)
    // give what is over each canvas apart from what is under it: where the two agree the ink
    // is solid, where they differ the canvas shows through by that much.
    let sw = width as usize;
    let covered = lay.cvs.iter().any(|l| {
        let (x0, y0, x1, y1) = l.vis;
        let n = (x1 - x0).max(0) as usize;
        n > 0 && (y0..y1).enumerate().any(|(k, yy)| {
            let r = yy as usize * sw + x0 as usize;
            cv.px.get(r..r + n) != l.under.get(k * n..k * n + n)
        })
    });
    if covered {
        let (mut ux0, mut uy0, mut ux1, mut uy1) = (width, h, 0, 0);
        for l in lay.cvs.iter().filter(|l| l.vis.2 > l.vis.0 && l.vis.3 > l.vis.1) {
            ux0 = ux0.min(l.vis.0);
            uy0 = uy0.min(l.vis.1);
            ux1 = ux1.max(l.vis.2);
            uy1 = uy1.max(l.vis.3);
        }
        let mut dark = Canvas::new(0x0000_0000);
        let mut light = Canvas::new(0x00ff_ffff);
        dark.set_clip(ux0, uy0, ux1, uy1);
        light.set_clip(ux0, uy0, ux1, uy1);
        lay.cv_mode = 2;
        lay.cv_at = 0;
        page_pass(&mut lay, &mut dark, &root, theme, &st, bg, width, view_h, page_bg);
        lay.cv_mode = 3;
        lay.cv_at = 0;
        page_pass(&mut lay, &mut light, &root, theme, &st, bg, width, view_h, page_bg);
        lay.cv_mode = 0;
        lay.h3.clear();
        for l in lay.cvs.iter_mut() {
            let (x0, y0, x1, y1) = l.vis;
            let n = (x1 - x0).max(0) as usize;
            let rows = (y1 - y0).max(0) as usize;
            let mut rgb: Vec<u32> = Vec::with_capacity(n * rows);
            let mut a: Vec<u8> = Vec::with_capacity(n * rows);
            let mut any = false;
            for yy in y0..y1 {
                let r = yy as usize * sw + x0 as usize;
                let (Some(dr), Some(lr)) = (dark.px.get(r..r + n), light.px.get(r..r + n)) else {
                    rgb.extend(std::iter::repeat(0).take(n));
                    a.extend(std::iter::repeat(0).take(n));
                    continue;
                };
                for (d, lt) in dr.iter().zip(lr.iter()) {
                    let through = (((lt >> 16) & 255) as i32 - ((d >> 16) & 255) as i32)
                        .max(((lt >> 8) & 255) as i32 - ((d >> 8) & 255) as i32)
                        .max((lt & 255) as i32 - (d & 255) as i32)
                        .max(0)
                        .min(255);
                    let cover = (255 - through) as u8;
                    any |= cover != 0;
                    a.push(cover);
                    rgb.push(if cover == 0 { 0 } else { d & 0x00ff_ffff });
                }
            }
            if any {
                l.rgb = rgb;
                l.a = a;
            }
        }
    }
    // a canvas with nothing over it: the picture has what is under it already
    for l in lay.cvs.iter_mut() {
        if l.a.is_empty() {
            l.under = Vec::new();
        }
    }
    LAYERS.with(|g| *g.borrow_mut() = std::mem::take(&mut lay.cvs));
    let pinned = match &root {
        Some(r) => {
            let over_all: Vec<&LBox> = all_fixed(r).into_iter().filter(|a| a.st.z.unwrap_or(0) >= 0).collect();
            if over_all.is_empty() {
                None
            } else {
                pinned_layer(&mut lay, &over_all, width, view_h, theme, &st, bg, page_bg)
            }
        }
        None => None,
    };
    GEOM.with(|g| *g.borrow_mut() = Some(std::mem::take(&mut lay.geom)));
    BACKDROP.with(|g| *g.borrow_mut() = back);
    (cv, h, hits, pinned)
}

/// How far apart a pixel drawn over black and over white is (its largest channel's difference):
/// how much of what is under it shows through (0 none, 255 all).
fn cover_gap(dark: u32, light: u32) -> u32 {
    let ch = |sh: u32| ((light >> sh) & 255).saturating_sub((dark >> sh) & 255);
    ch(16).max(ch(8)).max(ch(0)).min(255)
}

/// html's or body's background has a layer fixed to the screen (background-attachment: fixed).
fn fixed_root(root: &LBox) -> bool {
    let fixed = |b: &LBox| b.st.bg_geo.iter().any(|g| g.fixed) && (!b.st.grads.is_empty() || !b.st.bg_pics.is_empty());
    fixed(root) || root.kids.iter().any(|k| k.tag_is("body") && fixed(k))
}

/// The page's own background as it stands on the screen whatever the scroll: html's colour and
/// layers, then body's (its box taken to fill the screen, as a page's body does), over the
/// screen's width and the page's height of it, each layer placed against the screen.
#[allow(clippy::too_many_arguments)]
fn backdrop_of(lay: &mut Layout, root: &LBox, width: i32, view_h: i32, theme: &'static Theme, st: &State, bg: u32) -> Vec<u32> {
    let _view = crate::gfx::SizeSwap::to(width, view_h);
    let mut cv = Canvas::new(bg);
    {
        let mut cx = Ctx { cv: &mut cv, t: theme, st, draw: true, hits: Vec::new(), scroll: 0, bg, fg: theme.text, styled: true };
        let whole = (0, 0, width, view_h, 0);
        let boxes = BgBoxes { border: whole, pad: whole, content: whole, view: whole };
        let body = root.kids.iter().find(|k| k.tag_is("body"));
        for b in std::iter::once(root).chain(body) {
            let s = &b.st;
            let layered = !s.grads.is_empty() || !s.bg_pics.is_empty();
            let c = if layered { s.bgc } else { s.bga.or(s.bg) };
            if let Some(c) = c {
                let rgb = ((c.0.clamp(0, 255) as u32) << 16) | ((c.1.clamp(0, 255) as u32) << 8) | (c.2.clamp(0, 255) as u32);
                if c.3 >= 1.0 {
                    cx.cv.fill(0, 0, width, view_h, rgb);
                } else if c.3 > 0.0 {
                    cx.cv.fill_a(0, 0, width, view_h, rgb, round(c.3 * 255.0).clamp(0, 255) as u32);
                }
            }
            if layered {
                lay.paint_layers(&mut cx, s, &boxes);
            }
        }
    }
    cv.px
}

/// The page's own background fixed to the screen (html's or body's background-attachment:
/// fixed), and the page's picture's cover over it: the backdrop at the screen's width by `h`
/// (the page's part of the screen), and for each pixel of the page's picture how much of it is
/// the page's own (0 the backdrop shows through, 255 the page hides it; the picture's colour is
/// already that much of itself).
pub struct Backdrop {
    pub rgb: Vec<u32>,
    pub h: i32,
    pub a: Vec<u8>,
}

/// The backdrop of the page render_page drew last (None: the page has none).
pub fn take_backdrop() -> Option<Backdrop> {
    BACKDROP.with(|g| g.borrow_mut().take())
}

/// The page drawn once on `cv`: the boxes with no positioned box above them (against the first
/// screen) and the pinned boxes that go under the content, the content, then the rest of those
/// boxes. What else is pinned is its own layer, kept in place while the page scrolls.
#[allow(clippy::too_many_arguments)]
fn page_pass(lay: &mut Layout, cv: &mut Canvas, root: &Option<LBox>, theme: &'static Theme, st: &State, bg: u32, width: i32, view_h: i32, page_bg: Rgba) {
    let mut cx = Ctx { cv, t: theme, st, draw: true, hits: Vec::new(), scroll: 0, bg, fg: theme.text, styled: true };
    if let Some(r) = root {
        let tops: Vec<&LBox> = if positioned(r) { Vec::new() } else { own_abs(r) };
        let early: Vec<&LBox> = if tops.is_empty() { Vec::new() } else { abs_under_flow(r) };
        let goes_under = |a: &LBox| {
            let z = a.st.z.unwrap_or(0);
            z < 0 || early.iter().any(|e| std::ptr::eq(*e, a))
        };
        let under_all: Vec<&LBox> = all_fixed(r).into_iter().filter(|a| a.st.z.unwrap_or(0) < 0).collect();
        for a in tops.iter().chain(under_all.iter()) {
            if goes_under(*a) {
                lay.place_abs(&mut cx, a, 0, 0, width, view_h, page_bg);
            }
        }
        lay.block(&mut cx, r, 0, 0, width, page_bg, 0);
        for a in tops.iter() {
            if !goes_under(*a) {
                lay.place_abs(&mut cx, a, 0, 0, width, view_h, page_bg);
            }
        }
    }
    run_targets(lay, &mut cx.hits);
}

/// The words of lines that are links or that the page's scripts listen on, among the page's
/// targets (the text drew them as the view's own).
fn run_targets(lay: &mut Layout, hits: &mut Vec<crate::view::Hit>) {
    for h in hits.drain(..) {
        if let crate::view::Action::PageRun(h3) = h.act {
            lay.h3.push((h.x, h.y, h.w, h.h, h3, h.tag));
        }
    }
}

/// A canvas of the page, for the view to show what the page's scripts draw on it: its whole box
/// on the page, the part of that box that shows (inside the boxes that clip it; x0, y0, x1,
/// y1), and, when the page draws anything over that part, what is under the canvas there
/// (`under`) and what is over it (`rgb`, its colour with its coverage already applied, and `a`,
/// its coverage: 0 lets the canvas through, 255 hides it), row after row of that part. With
/// nothing over it the three are empty: the page's picture is all there is.
pub struct CvLayer {
    pub id: String,
    pub rect: (i32, i32, i32, i32),
    pub vis: (i32, i32, i32, i32),
    pub under: Vec<u32>,
    pub rgb: Vec<u32>,
    pub a: Vec<u8>,
}

/// The canvases of the page render_page drew last (once).
pub fn take_layers() -> Vec<CvLayer> {
    LAYERS.with(|g| std::mem::take(&mut *g.borrow_mut()))
}

/// What stays put on the screen while the page scrolls (position: fixed), drawn over it: where
/// its ink is on the page's part of the screen, its colour with its coverage already applied,
/// its coverage (0 lets the page through, 255 hides it), and what a tap on it does.
pub struct Pinned {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub rgb: Vec<u32>,
    pub a: Vec<u8>,
    pub hits: Vec<(i32, i32, i32, i32, String, String)>,
}

/// The pinned boxes drawn twice on a screen-sized surface, over black and over white: where the
/// two agree the ink is solid; where they differ the page shows through by that much. So an
/// empty overlay over the whole screen hides nothing.
#[allow(clippy::too_many_arguments)]
fn pinned_layer(lay: &mut Layout, boxes: &[&LBox], width: i32, view_h: i32, theme: &'static Theme, st: &State, bg: u32, page_bg: Rgba) -> Option<Pinned> {
    let _view = crate::gfx::SizeSwap::to(width, view_h);
    let mut dark = Canvas::new(0x0000_0000);
    let mut light = Canvas::new(0x00ff_ffff);
    lay.h3.clear();
    lay.geom_mode = 2;
    {
        let mut cx = Ctx { cv: &mut dark, t: theme, st, draw: true, hits: Vec::new(), scroll: 0, bg, fg: theme.text, styled: true };
        for a in boxes.iter() {
            lay.place_abs(&mut cx, a, 0, 0, width, view_h, page_bg);
        }
        run_targets(lay, &mut cx.hits);
    }
    lay.geom_mode = 0;
    let hits = std::mem::take(&mut lay.h3);
    {
        let mut cx = Ctx { cv: &mut light, t: theme, st, draw: true, hits: Vec::new(), scroll: 0, bg, fg: theme.text, styled: true };
        for a in boxes.iter() {
            lay.place_abs(&mut cx, a, 0, 0, width, view_h, page_bg);
        }
    }
    lay.h3.clear();
    let n = (width as usize) * (view_h as usize);
    if dark.px.len() < n || light.px.len() < n {
        return None;
    }
    let mut cover: Vec<u8> = vec![0; n];
    let (mut x0, mut y0, mut x1, mut y1) = (width, view_h, -1i32, -1i32);
    for i in 0..n {
        let d = dark.px[i];
        let l = light.px[i];
        let dr = ((l >> 16) & 255) as i32 - ((d >> 16) & 255) as i32;
        let dg = ((l >> 8) & 255) as i32 - ((d >> 8) & 255) as i32;
        let db = (l & 255) as i32 - (d & 255) as i32;
        let through = dr.max(dg).max(db).max(0).min(255);
        let a = (255 - through) as u8;
        cover[i] = a;
        if a != 0 {
            let px_x = (i % (width as usize)) as i32;
            let px_y = (i / (width as usize)) as i32;
            x0 = x0.min(px_x);
            x1 = x1.max(px_x);
            y0 = y0.min(px_y);
            y1 = y1.max(px_y);
        }
    }
    if x1 < x0 || y1 < y0 {
        return None;
    }
    let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
    let mut rgb: Vec<u32> = Vec::with_capacity((w as usize) * (h as usize));
    let mut a: Vec<u8> = Vec::with_capacity((w as usize) * (h as usize));
    for yy in y0..=y1 {
        for xx in x0..=x1 {
            let i = (yy as usize) * (width as usize) + (xx as usize);
            rgb.push(dark.px[i] & 0x00ff_ffff);
            a.push(cover[i]);
        }
    }
    Some(Pinned { x: x0, y: y0, w, h, rgb, a, hits })
}

fn clone_box(k: &LBox) -> LBox {
    LBox {
        tag: k.tag.clone(),
        attrs: k.attrs.clone(),
        st: k.st.clone(),
        kids: k.kids.iter().map(clone_box).collect(),
        text: k.text.clone(),
        inline: k.inline,
        atomic: k.atomic,
        options: k.options.clone(),
        inner_text: k.inner_text.clone(),
        svg: k.svg.clone(),
        id: k.id,
    }
}

/// Loose text in a flex container, boxed as an item of its own.
fn anon_box(parent: &LBox, kids: Vec<LBox>) -> LBox {
    // the box the layout makes for loose text in a flex row: what text inherits from the box
    // around it (its font, colour, spacing, wrapping) and nothing of that box's own: not its
    // size limits (a button's 44px least height made its label's box that tall again inside
    // it), its place, its flex or its clipping
    let p = &parent.st;
    let st = Computed {
        vars: p.vars.clone(), fs_set: p.fs_set, bg_eff: p.bg_eff, font_size: p.font_size, font_weight: p.font_weight, text_transform: p.text_transform.clone(),
        text_align: p.text_align.clone(), visibility: p.visibility.clone(), color: p.color, inert: p.inert, nowrap: p.nowrap, ws: p.ws, wrap_any: p.wrap_any, collapse: p.collapse,
        spacing: p.spacing, caption_bottom: p.caption_bottom, ff: p.ff, italic: p.italic, ls: p.ls, deco: p.deco, deco_c: p.deco_c, line_height: p.line_height, lh_f: p.lh_f,
        lst: p.lst.clone(), display: Some("block".to_string()), flex_direction: "row".to_string(), flex_wrap: "nowrap".to_string(),
        margin4: [BoxLen::Px(0.0); 4], padding4: [BoxLen::Px(0.0); 4], border4: [0.0; 4], ..Default::default()
    };
    LBox { tag: None, attrs: Vec::new(), st: Box::new(st), kids, text: None, inline: false, atomic: false, options: Vec::new(), inner_text: String::new(), svg: None, id: 0 }
}

/// The page laid out at the panel's width, as a PNG as tall as the page: (png, content height).
pub fn render_png(html: &str, static_dirs: &[(String, String)]) -> (Vec<u8>, i32) {
    let doc = crate::html::parse(html);
    let dom = css::index(&doc.root);
    let panel = Panel { w: scr_w() as f64, h: scr_h() as f64 };
    let read = |h: &str| css::read_static(h, static_dirs);
    let sheets = css::page_sheets(&dom, &doc.root, &panel, &read);
    let styler = Styler::new(&sheets, &panel);
    let styles = styler.compute_all(&dom, &panel);
    let theme: &'static Theme = &THEMES[0];
    // the page background: html's or body's own, else the theme's (the browser's dark canvas
    // where html's color-scheme is dark)
    let mut page_bg: Rgba = ((theme.bg >> 16) as i32 & 255, (theme.bg >> 8) as i32 & 255, theme.bg as i32 & 255, 1.0);
    let mut own_bg = false;
    for (i, rec) in dom.nodes.iter().enumerate() {
        if (rec.tag == "html" || rec.tag == "body") && i < styles.len() {
            if let Some(c) = styles[i].bg {
                page_bg = over(c, (0, 0, 0, 1.0));
                own_bg = true;
            }
        }
    }
    if !own_bg && dom.nodes.iter().enumerate().any(|(i, r)| r.tag == "html" && i < styles.len() && styles[i].dark) {
        page_bg = (18, 18, 18, 1.0);
    }
    // the html element and its document index (the reference lays out from <html>)
    fn find_html<'a>(el: &'a El, idx: &mut usize) -> Option<(&'a El, usize)> {
        if el.tag == "html" {
            return Some((el, *idx));
        }
        *idx += 1;
        for k in &el.kids {
            if let Node::El(e) = k {
                if let Some(found) = find_html(e, idx) {
                    return Some(found);
                }
            }
        }
        None
    }
    let mut at = 0usize;
    let (html_el, html_idx) = find_html(&doc.root, &mut at).unwrap_or((&doc.root, 0));
    let mut idx = html_idx;
    let mut count = 0usize;
    let mut root = build(html_el, &styles, &mut idx, &mut count);
    if let Some(r) = root.as_mut() {
        let mut serial = 0usize;
        number_out_of_flow(r, &mut serial);
    }
    // every element's style was taken in step: the walk ends where the page's elements end
    let expect = html_idx + 1 + elements_in(html_el);
    if idx != expect {
        eprintln!("layout: the style walk ended at {} of {} (an element took another's style)", idx, expect);
    }
    let st = State::default();
    let bg = pack(page_bg, (0, 0, 0, 1.0));
    // measure first, then draw on a canvas as tall as the page
    let mut lay = Layout::new(static_dirs);
    let total = {
        let mut probe = Canvas::new(bg);
        let mut cx = Ctx { cv: &mut probe, t: theme, st: &st, draw: false, hits: Vec::new(), scroll: 0, bg, fg: theme.text, styled: true };
        root.as_ref().map(|r| lay.block(&mut cx, r, 0, 0, scr_w(), page_bg, 0).0).unwrap_or(0)
    };
    let saved = (scr_w(), scr_h());
    let _swap = crate::gfx::SizeSwap::to(saved.0, total.max(1).min(16000));
    let mut cv = Canvas::new(bg);
    let drawn = {
        let mut cx = Ctx { cv: &mut cv, t: theme, st: &st, draw: true, hits: Vec::new(), scroll: 0, bg, fg: theme.text, styled: true };
        match root.as_ref() {
            Some(r) => {
                // boxes with no positioned box above them are placed against the first screen (the
                // page's top, one screen tall); pinned boxes too; negative z-index under the content
                let tops: Vec<&LBox> = if positioned(r) { Vec::new() } else { own_abs(r) };
                let early: Vec<&LBox> = if tops.is_empty() { Vec::new() } else { abs_under_flow(r) };
                let goes_under = |a: &LBox| {
                    let z = a.st.z.unwrap_or(0);
                    z < 0 || early.iter().any(|e| std::ptr::eq(*e, a))
                };
                let pinned: Vec<&LBox> = all_fixed(r);
                for a in tops.iter().chain(pinned.iter()) {
                    if goes_under(*a) {
                        lay.place_abs(&mut cx, a, 0, 0, saved.0, saved.1, page_bg);
                    }
                }
                let d = lay.block(&mut cx, r, 0, 0, saved.0, page_bg, 0).0;
                for a in tops.iter().chain(pinned.iter()) {
                    if !goes_under(*a) {
                        lay.place_abs(&mut cx, a, 0, 0, saved.0, saved.1, page_bg);
                    }
                }
                d
            }
            None => 0,
        }
    };
    if drawn != total && drawn > 0 {
        // the page is as tall as it is drawn; the measuring pass disagreeing is said, not shown
        eprintln!("layout: measured {} px, drawn {} px", total, drawn);
        drop(_swap);
        BOXES.with(|v| {
            if let Some(list) = v.borrow_mut().as_mut() {
                list.clear(); // the boxes of the pass that is kept, not both
            }
        });
        let _swap2 = crate::gfx::SizeSwap::to(saved.0, drawn.min(16000));
        let mut cv2 = Canvas::new(bg);
        {
            let mut cx = Ctx { cv: &mut cv2, t: theme, st: &st, draw: true, hits: Vec::new(), scroll: 0, bg, fg: theme.text, styled: true };
            if let Some(r) = &root {
                lay.block(&mut cx, r, 0, 0, saved.0, page_bg, 0);
            }
        }
        return (cv2.png(), drawn);
    }
    let png = cv.png();
    (png, total)
}
