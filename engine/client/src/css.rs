//! The page's CSS as the server module reads it: rules from linked sheets and <style>
//! blocks (media queries evaluated for this panel), selectors matched statically against
//! the page tree, and the cascade (importance, specificity, source order; the browser's own
//! small sheet first) to the declared value of every styled property per element. The second
//! piece of the in-device browser; `hom3nfe csscheck` is compared with the server module by
//! tools/csscheck.py. Then the computed values (inheritance, var(), colours, lengths).

use crate::html::{El, Node};
use crate::json::Value;

pub const MAX_RULES: usize = 12000;
pub const MAX_CSS_FILE: usize = 1024 * 1024;
pub const MAX_CSS_TOTAL: usize = 3 * 1024 * 1024;
/// How deep @media, @supports, @layer and @container blocks nest before the deeper ones are
/// passed over; how deep brackets nest in one declaration before it is dropped. A stylesheet
/// from the web must not make the engine recurse, copy or allocate without end.
pub const MAX_NEST: usize = 16;
pub const MAX_VALUE_NEST: usize = 32;
/// The most selector work one page's styles may take (compound selectors tried, rules applied):
/// real pages take under a tenth of it; past it the rest of the page gets the browser's own
/// sheet only, so no stylesheet can hold the screen.
pub const MATCH_BUDGET: u64 = 30_000_000;

thread_local! {
    /// selector work done for the page being styled (Styler::new starts it at 0)
    static WORK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The selector work done on this thread since the last Styler (for `hom3nfe webguards`).
pub fn work() -> u64 {
    WORK.with(|w| w.get())
}
pub const ROOT_PX: f64 = 16.0;

thread_local! {
    /// The root element's own font size for the page being styled and laid out on this thread:
    /// what 1rem is (a page whose html says 13px has rems of 13px, not 16).
    static REM_PX: std::cell::Cell<f64> = const { std::cell::Cell::new(ROOT_PX) };
}

/// One rem in CSS px for the page in hand.
pub fn rem_px() -> f64 {
    REM_PX.with(|r| r.get())
}

fn set_rem_px(v: f64) {
    REM_PX.with(|r| r.set(if v.is_finite() && v > 0.0 { v } else { ROOT_PX }));
}

/// A form control's own font size in CSS px (a browser's font: -webkit-small-control).
pub const CONTROL_PX: f64 = 13.333;

/// What a browser applies before the page's own CSS (the parts that change how text reads).
pub const UA_CSS: &str = "b, strong { font-weight: bold } h1, h2, h3, h4, h5, h6, th { font-weight: bold }\n\
h1 { font-size: 2em } h2 { font-size: 1.5em } h3 { font-size: 1.17em } h5 { font-size: 0.83em } h6 { font-size: 0.67em }\n\
small { font-size: smaller }\n\
[hidden] { display: none }\n\
dialog:not([open]) { display: none }\n\
details:not([open]) > :not(summary) { display: none !important }\n\
[popover]:not([data-popover-open]) { display: none }\n\
dialog { position: fixed; top: 0; right: 0; bottom: 0; left: 0; margin: auto; max-width: calc(100% - 38px); max-height: 90vh; overflow: auto; padding: 16px; border: 1px solid #777777; background: #161616; color: #eeeeee; z-index: 2147483000 }\n\
table { display: table; border-spacing: 2px; border-collapse: separate; box-sizing: border-box }\n\
caption { display: table-caption; text-align: center }\n\
thead { display: table-header-group; vertical-align: middle } tbody { display: table-row-group; vertical-align: middle } tfoot { display: table-footer-group; vertical-align: middle }\n\
tr { display: table-row; vertical-align: middle } td, th { display: table-cell; vertical-align: inherit; padding: 1px } th { text-align: center }\n\
col { display: table-column } colgroup { display: table-column-group }\n\
a[href] { text-decoration: underline } u, ins { text-decoration: underline } s, strike, del { text-decoration: line-through }\n\
i, em, cite, var, dfn, address { font-style: italic } code, kbd, samp, tt, pre { font-family: monospace } pre, listing, xmp, plaintext { white-space: pre }\n\
ul, menu { list-style-type: disc } ol { list-style-type: decimal } ul ul, ol ul, menu ul, ul menu { list-style-type: circle } ul ul ul, ol ul ul, ul ol ul, ol ol ul { list-style-type: square }\n\
ul ul, ul ol, ul menu, ul dl, ol ul, ol ol, ol menu, ol dl, menu ul, menu ol, menu menu, menu dl, dl ul, dl ol, dl menu, dl dl { margin-top: 0; margin-bottom: 0 }\n\
button, select, input[type=button], input[type=submit], input[type=reset], input[type=search], input[type=color], input[type=checkbox], input[type=radio] { box-sizing: border-box }";

/// What a stylesheet can say of an SVG shape's paint: kept per element (Computed.svg) and written
/// onto the shape as attributes for the drawing (stylesheet over attribute, inline style over both).
const SVG_PAINT: &[&str] = &["fill", "stroke", "stroke-width", "fill-opacity", "stroke-opacity", "stroke-linecap", "stroke-linejoin", "stroke-miterlimit", "stop-color", "stop-opacity", "opacity"];

const STYLED: &[&str] = &[
    "color", "background", "background-color", "border", "border-color", "border-width", "border-style", "border-radius",
    "font-size", "font-weight", "text-transform", "text-align", "display", "visibility", "font", "position", "flex-direction",
    "flex-wrap", "flex-flow", "flex", "flex-grow", "order", "scroll-snap-type", "scroll-snap-align", "grid-template-columns", "grid-template-rows", "gap", "column-gap", "grid-gap", "grid-column-gap",
    "grid-column", "grid-column-start", "grid-column-end", "grid-row", "grid-row-start", "overflow", "overflow-x", "overflow-y", "opacity", "pointer-events", "animation", "animation-name", "white-space",
    "left", "right", "inset", "z-index", "transform", "transform-origin", "perspective", "perspective-origin", "backface-visibility", "transform-style", "resize", "object-fit", "aspect-ratio",
    // a checkbox's and a radio button's colour, and whether the browser draws a control at all;
    // the colours the browser draws its controls and the page's canvas in
    "accent-color", "appearance", "-webkit-appearance", "color-scheme",
    "fill", "stroke", "stroke-width", "fill-opacity", "stroke-opacity", "stroke-linecap", "stroke-linejoin", "stroke-miterlimit", "stop-color", "stop-opacity",
    "padding",
    // the box model, for the layout engine
    "margin", "margin-top", "margin-right", "margin-bottom", "margin-left", "padding-top", "padding-right", "padding-bottom", "padding-left", "border-top", "border-right", "border-bottom", "border-left", "border-top-width", "border-right-width", "border-bottom-width", "border-left-width", "width", "height", "min-width", "max-width", "min-height", "max-height", "line-height", "box-sizing",
    // flexible boxes, for the layout engine
    "justify-content", "align-items", "align-self", "align-content", "place-items", "justify-items", "place-self", "justify-self", "flex-shrink", "flex-basis", "row-gap",
    "top", "bottom",
    // tables, for the layout engine
    "vertical-align", "border-collapse", "border-spacing", "table-layout", "caption-side",
    // text, for the layout engine
    "font-family", "font-style", "letter-spacing", "text-decoration", "text-decoration-line",
    "text-decoration-color",
    // each side's border colour
    "border-top-color", "border-right-color", "border-bottom-color", "border-left-color",
    "text-overflow", "list-style", "list-style-type",
    // whether a word too long for its line may be cut there
    "overflow-wrap", "word-wrap", "word-break",
    // a picture behind a box, and one that shapes it (an icon drawn in the box's colour)
    "background-size", "background-position", "mask", "mask-image", "mask-size", "mask-position",
    // each background layer's repeat, the box it is placed in and drawn in, and whether it is fixed
    "background-repeat", "background-origin", "background-clip", "background-attachment",
    "-webkit-mask", "-webkit-mask-image", "-webkit-mask-size", "-webkit-mask-position",
    // what a ::before or ::after generates; a box's shadows; its filter (a drop shadow)
    "content", "box-shadow", "filter",
    // each side's line style
    "border-top-style", "border-right-style", "border-bottom-style", "border-left-style",
    // a picture, a gradient or a backdrop of lines behind the box
    "background-image",
    // the glow or shadow behind its text (inherited)
    "text-shadow",
];
const STATE_PSEUDO: &[&str] = &[
    "hover", "focus", "active", "visited", "focus-within", "focus-visible", "target", "link", "any-link", "placeholder-shown",
    "invalid", "valid", "default", "indeterminate", "read-only", "read-write", "required", "optional", "in-range",
    "out-of-range", "fullscreen", "modal", "open",
];

/// The panel the page is laid out for (media queries, vw/vh).
pub struct Panel {
    pub w: f64,
    pub h: f64,
}

// ------------------------------------------------------------------ the page as an indexed tree

pub struct Rec {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub parent: Option<usize>,
    pub kids: Vec<usize>,
    pub has_text: bool,
    /// its class names, sorted, each once (looked up by halves: an element with thousands of
    /// classes costs no more to match than one with a few)
    pub classes: Vec<String>,
}

impl Rec {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// Every element in document order with its parent and element children (index 0 is root).
pub struct Dom {
    pub nodes: Vec<Rec>,
}

pub fn index(root: &El) -> Dom {
    let mut nodes: Vec<Rec> = Vec::new();
    let mut stack: Vec<(&El, Option<usize>)> = vec![(root, None)];
    // depth-first, children in order: push children reversed
    while let Some((el, parent)) = stack.pop() {
        let i = nodes.len();
        let has_text = el.kids.iter().any(|k| matches!(k, Node::Text(t) if !t.trim().is_empty()));
        let mut classes: Vec<String> = el.attr("class").unwrap_or("").split_whitespace().map(|c| c.to_string()).collect();
        classes.sort_unstable();
        classes.dedup();
        nodes.push(Rec { tag: el.tag.clone(), attrs: el.attrs.clone(), parent, kids: Vec::new(), has_text, classes });
        if let Some(p) = parent {
            nodes[p].kids.push(i);
        }
        for k in el.kids.iter().rev() {
            if let Node::El(c) = k {
                stack.push((c, Some(i)));
            }
        }
    }
    // children were pushed in document order? popping a reversed push gives the first child
    // first, so kids lists are in document order already
    Dom { nodes }
}

// ------------------------------------------------------------------ sheets

/// Only the styled properties and custom properties are kept, as the server module keeps.
fn styled(name: &str) -> bool {
    name.starts_with("--") || STYLED.contains(&name)
}

fn strip_comments(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut i = 0;
    let b = t.as_bytes();
    while i < b.len() {
        if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            match t[i + 2..].find("*/") {
                Some(p) => i = i + 2 + p + 2,
                None => break,
            }
            continue;
        }
        let ch = t[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// t[i] == '{': index just past its matching '}' (strings respected), or len.
fn block_end(t: &[u8], mut i: usize) -> usize {
    let mut depth = 0i32;
    let mut q: u8 = 0;
    while i < t.len() {
        let ch = t[i];
        if q != 0 {
            if ch == b'\\' {
                i += 1;
            } else if ch == q {
                q = 0;
            }
        } else if ch == b'"' || ch == b'\'' {
            q = ch;
        } else if ch == b'{' {
            depth += 1;
        } else if ch == b'}' {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    t.len()
}

/// Split on sep at bracket depth 0, outside strings (the server's _split_top).
/// A value's words at bracket depth 0: calc(4px * 2) 12px is two words, not four.
pub fn words(v: &str) -> Vec<String> {
    split_top(&v.split_whitespace().collect::<Vec<_>>().join(" "), ' ')
}

/// `flex` as its three parts (CSS Flexbox 7.1.1): how it grows, how it shrinks, its basis (None:
/// auto). A part left out is 1, 1 and 0%: `flex: 1` grows from nothing (equal shares), `flex: 1
/// 200px` from 200 px. None: not one a browser reads.
fn flex_parts(v: &str) -> Option<(f64, f64, Option<String>)> {
    let ws = words(&v.trim().to_ascii_lowercase());
    match ws.iter().map(|w| w.as_str()).collect::<Vec<_>>().as_slice() {
        ["none"] => return Some((0.0, 0.0, None)),
        ["auto"] => return Some((1.0, 1.0, None)),
        ["initial"] => return Some((0.0, 1.0, None)),
        [] => return None,
        _ => {}
    }
    let mut nums: Vec<f64> = Vec::new();
    let mut basis: Option<String> = None;
    for w in ws {
        match w.parse::<f64>() {
            Ok(x) if nums.len() < 2 && x >= 0.0 && x.is_finite() => nums.push(x),
            _ if basis.is_none() => basis = Some(w),
            _ => return None,
        }
    }
    let basis = basis.unwrap_or_else(|| "0%".to_string());
    Some((nums.first().copied().unwrap_or(1.0), nums.get(1).copied().unwrap_or(1.0), if basis == "auto" || basis == "content" { None } else { Some(basis) }))
}

/// `width` said by what is in the box: 1 min-content, 2 max-content, 3 fit-content, 0 any other.
fn fit_word(v: &str) -> u8 {
    let v = v.trim().to_ascii_lowercase();
    match v.trim_start_matches("-webkit-").trim_start_matches("-moz-") {
        "min-content" => 1,
        "max-content" => 2,
        "fit-content" => 3,
        _ => 0,
    }
}

/// The text's own colour where a box's colour is currentColor (its borders, its background, its
/// shadow): the word as the colour it stands for.
fn with_current(v: &str, c: Rgba) -> Option<String> {
    let low = v.to_ascii_lowercase();
    if !low.contains("currentcolor") {
        return None;
    }
    Some(low.replace("currentcolor", &format!("rgba({}, {}, {}, {})", c.0, c.1, c.2, c.3)))
}

pub fn split_top(text: &str, sep: char) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut q: Option<char> = None;
    for ch in text.chars() {
        if let Some(qq) = q {
            cur.push(ch);
            if ch == qq {
                q = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' || ch == '`' {
            q = Some(ch);
        } else if ch == '(' || ch == '[' || ch == '{' {
            depth += 1;
        } else if ch == ')' || ch == ']' || ch == '}' {
            depth -= 1;
        }
        if ch == sep && depth == 0 {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

fn split_decls(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut deepest = 0i32;
    let mut q: Option<char> = None;
    for ch in body.chars() {
        if let Some(qq) = q {
            cur.push(ch);
            if ch == qq {
                q = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            q = Some(ch);
        } else if ch == '(' {
            depth += 1;
            deepest = deepest.max(depth);
        } else if ch == ')' {
            depth -= 1;
        }
        if ch == ';' && depth == 0 {
            // a declaration nested deeper than any real one is dropped, not worked through
            if deepest as usize <= MAX_VALUE_NEST {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
            deepest = 0;
        } else {
            cur.push(ch);
        }
    }
    if deepest as usize <= MAX_VALUE_NEST {
        out.push(cur);
    }
    out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

thread_local! {
    /// the advance of "0" in ems of the face of the element being styled: its "ch"
    static CH_EM: std::cell::Cell<f64> = const { std::cell::Cell::new(CH_OF[0]) };
}

/// "0"'s advance in ems in each family's face (sans, mono, serif: the DejaVu faces in fonts/), a
/// "ch" as a browser takes it
const CH_OF: [f64; 3] = [0.63623046875, 0.60205078125, 0.63623046875];

/// The x-height in ems of those faces (1120 of 2048): an "ex"
const EX_EM: f64 = 0.546875;

/// A CSS length in px (px, rem, em, %, vw, vh, pt, ch, ex, vmin, vmax, the small, large and
/// dynamic viewport units, cm, mm, q, in, pc; calc/min/max/clamp of those), or None.
pub fn length(v: &str, em: f64, parent_px: f64, panel: &Panel) -> Option<f64> {
    let v = v.trim().to_ascii_lowercase();
    if v.is_empty() {
        return None;
    }
    for f in ["min", "max", "clamp"] {
        if v.starts_with(&format!("{}(", f)) && v.ends_with(')') {
            let inner = &v[f.len() + 1..v.len() - 1];
            let mut args: Vec<f64> = Vec::new();
            for a in split_top(inner, ',') {
                args.push(length(&a, em, parent_px, panel)?);
            }
            if args.is_empty() {
                return None;
            }
            return match f {
                "min" => Some(args.iter().cloned().fold(f64::INFINITY, f64::min)),
                "max" => Some(args.iter().cloned().fold(f64::NEG_INFINITY, f64::max)),
                _ => {
                    if args.len() != 3 {
                        None
                    } else {
                        Some(args[0].max(args[1].min(args[2])))
                    }
                }
            };
        }
    }
    if v.starts_with("calc(") && v.ends_with(')') {
        let (a, pc) = calc_lin(&v[5..v.len() - 1], em, panel)?;
        return Some(a + pc * parent_px / 100.0);
    }
    // ^(-?[\d.]+)(px|rem|em|%|vw|vh|pt)?$
    let b = v.as_bytes();
    let mut i = 0;
    if i < b.len() && b[i] == b'-' {
        i += 1;
    }
    let ns = i;
    while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
        i += 1;
    }
    if i == ns {
        return None;
    }
    let num: f64 = v[..i].parse().ok()?;
    let unit = &v[i..];
    let unit = if unit.is_empty() {
        if num == 0.0 {
            "px"
        } else {
            return None;
        }
    } else {
        unit
    };
    match unit {
        "px" => Some(num),
        "rem" => Some(num * rem_px()),
        "em" => Some(num * em),
        "%" => Some(num * parent_px / 100.0),
        "vw" | "svw" | "lvw" | "dvw" => Some(num * panel.w / crate::layout::sc() / 100.0),
        "vh" | "svh" | "lvh" | "dvh" => Some(num * panel.h / crate::layout::sc() / 100.0),
        "vmin" => Some(num * panel.w.min(panel.h) / crate::layout::sc() / 100.0),
        "vmax" => Some(num * panel.w.max(panel.h) / crate::layout::sc() / 100.0),
        "pt" => Some(num * 4.0 / 3.0),
        "ch" => Some(num * em * CH_EM.with(|c| c.get())),
        "ex" => Some(num * em * EX_EM),
        "cm" => Some(num * 96.0 / 2.54),
        "mm" => Some(num * 96.0 / 25.4),
        "q" => Some(num * 96.0 / 101.6),
        "in" => Some(num * 96.0),
        "pc" => Some(num * 16.0),
        _ => None,
    }
}

/// A media query as the panel sees it; unknown features: no.
pub fn media_ok(cond: &str, panel: &Panel) -> bool {
    let c = cond.trim().to_ascii_lowercase();
    if c.is_empty() {
        return true;
    }
    for part in c.split(',') {
        let part = part.trim();
        let mut ok = true;
        if part.starts_with("not ") || part.starts_with("print") || part.contains(" print") {
            ok = false;
        }
        // features: \(\s*([a-z-]+)\s*:\s*([^)]+)\)
        let mut rest = part;
        let mut saw_colon_feature = false;
        while let Some(p) = rest.find('(') {
            let after = &rest[p + 1..];
            let close = match after.find(')') {
                Some(c) => c,
                None => break,
            };
            let inner = after[..close].trim();
            rest = &after[close + 1..];
            if let Some(ci) = inner.find(':') {
                let feat = inner[..ci].trim();
                let val = inner[ci + 1..].trim();
                saw_colon_feature = true;
                // a media query's rems and ems are the initial 16px, whatever the page's root says
                let page_rem = rem_px();
                set_rem_px(ROOT_PX);
                let px = length(val, ROOT_PX, ROOT_PX, panel);
                set_rem_px(page_rem);
                ok = ok
                    && match feat {
                        // the viewport in CSS px: the panel's pixels over the CSS scale
                        "max-width" => px.map(|x| panel.w / crate::layout::sc() <= x).unwrap_or(false),
                        "min-width" => px.map(|x| panel.w / crate::layout::sc() >= x).unwrap_or(false),
                        "max-height" => px.map(|x| panel.h / crate::layout::sc() <= x).unwrap_or(false),
                        "min-height" => px.map(|x| panel.h / crate::layout::sc() >= x).unwrap_or(false),
                        "orientation" => val == if panel.h >= panel.w { "portrait" } else { "landscape" },
                        "prefers-color-scheme" => val == "dark",
                        // this screen cannot animate a page's decoration: pages are told so
                        "prefers-reduced-motion" => val == "reduce",
                        "hover" | "pointer" => val == "none" || val == "coarse",
                        _ => false,
                    };
            }
        }
        // a bare (feature) without a value, and no feature with a value anywhere: no
        if !saw_colon_feature && bare_feature(part) {
            ok = false;
        }
        if ok {
            return true;
        }
    }
    false
}

fn bare_feature(part: &str) -> bool {
    // \b(and\s+)?\(\s*[a-z-]+\s*\) with no ':' in the part
    if part.contains(':') {
        return false;
    }
    let mut rest = part;
    while let Some(p) = rest.find('(') {
        let after = &rest[p + 1..];
        if let Some(c) = after.find(')') {
            let inner = after[..c].trim();
            if !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
                return true;
            }
            rest = &after[c + 1..];
        } else {
            break;
        }
    }
    false
}

pub struct Rule {
    pub head: String,
    pub decls: Vec<(String, String, bool)>,
    pub order: usize,
}

/// [(selector text, declarations, order)] in source order; bounded (the server's parse_css).
pub fn parse_css(text: &str, order0: usize, panel: &Panel) -> Vec<Rule> {
    let t = strip_comments(text);
    parse_rules(&t, order0, panel, 0)
}

/// The rules of a sheet whose comments are gone; `depth` at-rule blocks deep.
fn parse_rules(t: &str, order0: usize, panel: &Panel, depth: usize) -> Vec<Rule> {
    let tb = t.as_bytes();
    let mut rules: Vec<Rule> = Vec::new();
    let mut i = 0usize;
    let mut order = order0;
    while i < tb.len() && rules.len() < MAX_RULES {
        let j = match t[i..].find('{') {
            Some(p) => i + p,
            None => break,
        };
        let mut head = t[i..j].trim().to_string();
        if head.starts_with('@') {
            if let Some(semi) = head.rfind(';') {
                head = head[semi + 1..].trim().to_string();
            }
        }
        let end = block_end(tb, j);
        let body = &t[j + 1..end.saturating_sub(1).max(j + 1)];
        i = end;
        if head.starts_with('@') {
            let low = head.to_ascii_lowercase();
            if depth >= MAX_NEST || rules.len() >= MAX_RULES {
                continue;
            }
            if low.starts_with("@media") {
                if media_ok(&head[6..], panel) {
                    let sub = parse_rules(body, order, panel, depth + 1);
                    order += sub.len();
                    rules.extend(sub);
                }
            } else if low.starts_with("@supports") || low.starts_with("@layer") || low.starts_with("@container") {
                let sub = parse_rules(body, order, panel, depth + 1);
                order += sub.len();
                rules.extend(sub);
            }
            continue;
        }
        let mut decls: Vec<(String, String, bool)> = Vec::new();
        for d in split_decls(body) {
            let ci = match d.find(':') {
                Some(c) => c,
                None => continue,
            };
            let k = d[..ci].trim().to_ascii_lowercase();
            let mut v = d[ci + 1..].trim().to_string();
            let mut imp = false;
            if v.to_ascii_lowercase().ends_with("!important") {
                v = v[..v.len() - 10].trim().to_string();
                imp = true;
            }
            if styled(&k) {
                if let Some(slot) = decls.iter_mut().find(|(n, _, _)| *n == k) {
                    slot.1 = v;
                    slot.2 = imp;
                } else {
                    decls.push((k, v, imp));
                }
            }
        }
        if !decls.is_empty() {
            rules.push(Rule { head, decls, order });
            order += 1;
        }
    }
    rules
}

// ------------------------------------------------------------------ selectors

#[derive(Clone)]
pub enum Pseudo {
    Simple(String),
    Nth(String, i32, i32),
    List(String, Vec<Compound>),
}

#[derive(Clone)]
pub struct Compound {
    pub tag: String,
    pub ids: Vec<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<(String, Option<String>, String)>,
    pub root: bool,
    pub pseudo: Vec<Pseudo>,
    pub spec: [u32; 3],
    /// a selector's last part may name a pseudo-element: 1 ::before, 2 ::after (0 none): the
    /// rule styles the box generated there, not the element
    pub pe: u8,
}

pub struct Selector {
    pub parts: Vec<(Compound, char)>,
    pub spec: [u32; 3],
}

fn sel_tokens(sel: &str) -> Option<Vec<String>> {
    let mut toks: Vec<String> = Vec::new();
    let mut cur = String::new();
    let (mut depth, mut brk) = (0i32, 0i32);
    for ch in sel.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            '[' => brk += 1,
            ']' => brk -= 1,
            _ => {}
        }
        if depth == 0 && brk == 0 && (ch.is_whitespace() || ch == '>' || ch == '+' || ch == '~') {
            if !cur.is_empty() {
                toks.push(std::mem::take(&mut cur));
            }
            if ch == '>' || ch == '+' || ch == '~' {
                toks.push(ch.to_string());
            }
            continue;
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        toks.push(cur);
    }
    if depth != 0 || brk != 0 {
        return None;
    }
    Some(toks)
}

fn parse_nth(arg: &str) -> Option<(i32, i32)> {
    let a: String = arg.trim().to_ascii_lowercase().chars().filter(|c| *c != ' ').collect();
    if a == "odd" {
        return Some((2, 1));
    }
    if a == "even" {
        return Some((2, 0));
    }
    if let Some(np) = a.find('n') {
        let k = &a[..np];
        let kk: i32 = if k.is_empty() || k == "+" {
            1
        } else if k == "-" {
            -1
        } else {
            k.parse().ok()?
        };
        let rest = &a[np + 1..];
        let b: i32 = if rest.is_empty() {
            0
        } else {
            if !(rest.starts_with('+') || rest.starts_with('-')) {
                return None;
            }
            rest.parse().ok()?
        };
        return Some((kk, b));
    }
    let b: i32 = a.parse().ok()?;
    Some((0, b))
}

fn ident_len(s: &str) -> usize {
    // [\w-]+
    s.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-').count()
}

/// tag#id.class[attr]:pseudo(args) -> compound, or None when it cannot match statically.
fn parse_compound(tok: &str) -> Option<Compound> {
    let mut c = Compound { tag: String::new(), ids: Vec::new(), classes: Vec::new(), attrs: Vec::new(), root: false, pseudo: Vec::new(), spec: [0, 0, 0], pe: 0 };
    let b = tok.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    if n > 0 && b[0] == b'*' {
        i = 1;
    } else if n > 0 && b[0].is_ascii_alphabetic() {
        let l = ident_len(tok);
        c.tag = tok[..l].to_ascii_lowercase();
        c.spec[2] += 1;
        i = l;
    }
    while i < n {
        let ch = b[i];
        if ch == b'#' || ch == b'.' {
            let l = ident_len(&tok[i + 1..]);
            if l == 0 {
                return None;
            }
            let name = tok[i + 1..i + 1 + l].to_string();
            if ch == b'#' {
                c.ids.push(name);
                c.spec[0] += 1;
            } else {
                c.classes.push(name);
                c.spec[1] += 1;
            }
            i += 1 + l;
        } else if ch == b'[' {
            let j = match tok[i..].find(']') {
                Some(p) => i + p,
                None => return None,
            };
            let inner = tok[i + 1..j].trim();
            // ([\w-]+)\s*(?:([~|^$*]?=)\s*["']?([^"'\]]*)["']?)?\s*(?:\s[iIsS])?
            let l = ident_len(inner);
            if l == 0 {
                return None;
            }
            let name = inner[..l].to_ascii_lowercase();
            let rest = inner[l..].trim_start();
            if rest.is_empty() {
                c.attrs.push((name, None, String::new()));
            } else {
                let (op, after) = if rest.starts_with('=') {
                    ("=", &rest[1..])
                } else if rest.len() >= 2 && &rest[1..2] == "=" && "~|^$*".contains(&rest[..1]) {
                    (&rest[..2], &rest[2..])
                } else {
                    return None;
                };
                let mut val = after.trim().to_string();
                if val.ends_with(" i") || val.ends_with(" s") || val.ends_with(" I") || val.ends_with(" S") {
                    val = val[..val.len() - 2].trim().to_string();
                }
                if val.starts_with('"') || val.starts_with('\'') {
                    val = val[1..].to_string();
                }
                if val.ends_with('"') || val.ends_with('\'') {
                    val = val[..val.len() - 1].to_string();
                }
                c.attrs.push((name, Some(op.to_string()), val));
            }
            c.spec[1] += 1;
            i = j + 1;
        } else if ch == b':' {
            if tok[i..].starts_with("::") {
                return None;
            }
            let l = ident_len(&tok[i + 1..]);
            if l == 0 {
                return None;
            }
            let name = tok[i + 1..i + 1 + l].to_ascii_lowercase();
            i += 1 + l;
            let mut arg: Option<String> = None;
            if i < n && b[i] == b'(' {
                let mut depth = 0i32;
                let mut j = i;
                while j < n {
                    if b[j] == b'(' {
                        depth += 1;
                    } else if b[j] == b')' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    j += 1;
                }
                if j >= n {
                    return None;
                }
                arg = Some(tok[i + 1..j].to_string());
                i = j + 1;
            }
            if STATE_PSEUDO.contains(&name.as_str()) {
                return None;
            }
            match name.as_str() {
                "root" => {
                    c.root = true;
                    c.spec[1] += 1;
                }
                "first-child" | "last-child" | "only-child" | "first-of-type" | "last-of-type" | "only-of-type" | "empty"
                | "checked" | "disabled" | "enabled" => {
                    c.pseudo.push(Pseudo::Simple(name));
                    c.spec[1] += 1;
                }
                "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                    let (a, bb) = parse_nth(arg.as_deref().unwrap_or(""))?;
                    c.pseudo.push(Pseudo::Nth(name, a, bb));
                    c.spec[1] += 1;
                }
                "not" | "is" | "where" | "matches" => {
                    let mut subs: Vec<Compound> = Vec::new();
                    for part in split_top(arg.as_deref().unwrap_or(""), ',') {
                        if let Some(sub) = parse_compound(part.trim()) {
                            subs.push(sub);
                        }
                    }
                    if subs.is_empty() {
                        if name == "not" {
                            continue;
                        }
                        return None;
                    }
                    if name != "where" {
                        let best = subs.iter().map(|s| s.spec).max().unwrap_or([0, 0, 0]);
                        for k in 0..3 {
                            c.spec[k] += best[k];
                        }
                    }
                    c.pseudo.push(Pseudo::List(name, subs));
                }
                _ => return None,
            }
        } else {
            return None;
        }
    }
    Some(c)
}

/// A selector's pseudo-element at its end (::before, ::after, or the old :before, :after): the
/// selector without it and 1 (before) or 2 (after); 0 when it names none.
fn pseudo_element(sel: &str) -> (String, u8) {
    let low = sel.to_ascii_lowercase();
    for (suffix, pe) in [("::before", 1u8), ("::after", 2), (":before", 1), (":after", 2)] {
        if low.ends_with(suffix) {
            let mut rest = sel[..sel.len() - suffix.len()].to_string();
            // nothing before it in its part (".card ::before", "::after"): any element's
            if rest.is_empty() || rest.ends_with(|c: char| c.is_whitespace() || c == '>' || c == '+' || c == '~') {
                rest.push('*');
            }
            return (rest, pe);
        }
    }
    (sel.to_string(), 0)
}

pub fn parse_selector(sel: &str) -> Option<Selector> {
    let sel = sel.trim();
    if sel.is_empty() || sel.len() > 300 {
        return None;
    }
    let (sel, pe) = pseudo_element(sel);
    let sel = sel.as_str();
    let toks = sel_tokens(sel)?;
    if toks.is_empty() {
        return None;
    }
    let mut parts: Vec<(Compound, char)> = Vec::new();
    let mut comb = ' ';
    for tok in toks {
        if tok == ">" || tok == "+" || tok == "~" {
            comb = tok.chars().next().unwrap_or(' ');
            continue;
        }
        let cpd = parse_compound(&tok)?;
        parts.push((cpd, comb));
        comb = ' ';
    }
    if parts.is_empty() || parts.len() > 12 {
        return None;
    }
    if pe != 0 {
        // the pseudo-element counts as a type selector does
        if let Some((last, _)) = parts.last_mut() {
            last.pe = pe;
            last.spec[2] += 1;
        }
    }
    let mut spec = [0u32; 3];
    for (p, _) in parts.iter() {
        for k in 0..3 {
            spec[k] += p.spec[k];
        }
    }
    Some(Selector { parts, spec })
}

fn siblings(dom: &Dom, i: usize) -> Vec<usize> {
    match dom.nodes[i].parent {
        Some(p) => dom.nodes[p].kids.clone(),
        None => vec![i],
    }
}

fn prev_el(dom: &Dom, i: usize) -> Option<usize> {
    let sib = siblings(dom, i);
    let pos = sib.iter().position(|k| *k == i)?;
    if pos > 0 {
        Some(sib[pos - 1])
    } else {
        None
    }
}

fn nth_ok(pos: i32, a: i32, b: i32) -> bool {
    if a == 0 {
        return pos == b;
    }
    (pos - b) % a == 0 && (pos - b) / a >= 0
}

fn match_compound(dom: &Dom, i: usize, c: &Compound) -> bool {
    WORK.with(|w| w.set(w.get() + 1));
    let el = &dom.nodes[i];
    if el.tag == "root" || el.tag == "frag" {
        return false;
    }
    if !c.tag.is_empty() && el.tag != c.tag {
        return false;
    }
    if c.root && el.tag != "html" {
        return false;
    }
    if !c.ids.is_empty() {
        match el.attr("id") {
            Some(id) if c.ids.iter().any(|x| x == id) => {}
            _ => return false,
        }
    }
    if !c.classes.is_empty() {
        if !c.classes.iter().all(|x| el.classes.binary_search(x).is_ok()) {
            return false;
        }
    }
    for (name, op, val) in c.attrs.iter() {
        let v = match el.attr(name) {
            Some(v) => v,
            None => return false,
        };
        let ok = match op.as_deref() {
            None => true,
            Some("=") => v == val,
            Some("~=") => v.split_whitespace().any(|w| w == val),
            Some("^=") => v.starts_with(val.as_str()),
            Some("$=") => v.ends_with(val.as_str()),
            Some("*=") => v.contains(val.as_str()),
            Some("|=") => v == val || v.starts_with(&format!("{}-", val)),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    for ps in c.pseudo.iter() {
        match ps {
            Pseudo::List(name, subs) => {
                let hit = subs.iter().any(|s| match_compound(dom, i, s));
                if (name == "not") == hit {
                    return false;
                }
            }
            Pseudo::Simple(name) => match name.as_str() {
                "checked" | "disabled" => {
                    if el.attr(name).is_none() {
                        return false;
                    }
                }
                "enabled" => {
                    if el.attr("disabled").is_some() {
                        return false;
                    }
                }
                "empty" => {
                    if !el.kids.is_empty() || el.has_text {
                        return false;
                    }
                }
                _ => {
                    let mut sib = siblings(dom, i);
                    if name.ends_with("of-type") {
                        sib.retain(|k| dom.nodes[*k].tag == el.tag);
                    }
                    let idx = sib.iter().position(|k| *k == i).unwrap_or(0);
                    let (pos, rpos) = (idx as i32 + 1, sib.len() as i32 - idx as i32);
                    let bad = match name.as_str() {
                        "first-child" | "first-of-type" => pos != 1,
                        "last-child" | "last-of-type" => rpos != 1,
                        "only-child" | "only-of-type" => sib.len() != 1,
                        _ => false,
                    };
                    if bad {
                        return false;
                    }
                }
            },
            Pseudo::Nth(name, a, b) => {
                let mut sib = siblings(dom, i);
                if name.ends_with("of-type") {
                    sib.retain(|k| dom.nodes[*k].tag == el.tag);
                }
                let idx = sib.iter().position(|k| *k == i).unwrap_or(0);
                let (pos, rpos) = (idx as i32 + 1, sib.len() as i32 - idx as i32);
                let ok = if name.starts_with("nth-last") { nth_ok(rpos, *a, *b) } else { nth_ok(pos, *a, *b) };
                if !ok {
                    return false;
                }
            }
        }
    }
    true
}

/// Whether element i fits a selector as far as its part `part` (counted from the left): the
/// element is tried against that part, then the combinators are followed leftward while every
/// element the rest of the selector can still stand on is held at once. A step looks at no
/// element twice, so the work is at most the selector's parts times the elements above and
/// before i, however deep the page nests. (Trying one choice after another, as `matches_plain`
/// does, takes exponential time there: `x div div div div div div div div div p` over 200
/// nested divs did not finish.)
pub fn matches(dom: &Dom, i: usize, sel: &Selector, part: usize) -> bool {
    if !match_compound(dom, i, &sel.parts[part].0) {
        return false;
    }
    // held: one element (nearly always, and no list is made for it) or several
    let mut one = i;
    let mut many: Vec<usize> = Vec::new();
    for k in (0..part).rev() {
        let (want, comb) = (&sel.parts[k].0, sel.parts[k + 1].1);
        // the nearest that fits will do where whatever the next combinator reaches from a farther
        // one it reaches from the nearest too: up from up; and from earlier siblings anything but
        // the one just before (they share their parent, and what is before them)
        let nearest = k == 0
            || match (comb, sel.parts[k].1) {
                ('>', _) | ('+', _) | (' ', ' ') => true,
                ('~', next) => next != '+',
                _ => false,
            };
        if many.is_empty() && nearest {
            let mut hit = None;
            walk_left(dom, one, comb, |n| {
                if match_compound(dom, n, want) {
                    hit = Some(n);
                }
                hit.is_none()
            });
            match hit {
                Some(n) => one = n,
                None => return false,
            }
            continue;
        }
        let from = if many.is_empty() { vec![one] } else { std::mem::take(&mut many) };
        // from several elements the ways up and back run together: where one comes to an element
        // another has passed, all beyond it has been looked at
        let mut passed = std::collections::HashSet::new();
        for &e in from.iter() {
            walk_left(dom, e, comb, |n| {
                if from.len() > 1 && !passed.insert(n) {
                    return false;
                }
                let fits = match_compound(dom, n, want);
                if fits {
                    many.push(n);
                }
                !(fits && nearest)
            });
        }
        if many.is_empty() {
            return false;
        }
        if many.len() == 1 {
            one = many[0];
            many.clear();
        }
    }
    true
}

/// The elements a combinator leads to from element e, the nearest first, each given to `go_on`
/// until it says to stop.
fn walk_left(dom: &Dom, e: usize, comb: char, mut go_on: impl FnMut(usize) -> bool) {
    let parent = dom.nodes[e].parent;
    match comb {
        '>' => {
            if let Some(p) = parent {
                go_on(p);
            }
        }
        ' ' => {
            let mut up = parent;
            while let Some(p) = up {
                let t = dom.nodes[p].tag.as_str();
                if t == "root" || t == "frag" || !go_on(p) {
                    break;
                }
                up = dom.nodes[p].parent;
            }
        }
        _ => {
            let row: &[usize] = match parent {
                Some(p) => &dom.nodes[p].kids,
                None => &[],
            };
            let before = row.iter().position(|n| *n == e).unwrap_or(0);
            let far = if comb == '+' { before.saturating_sub(1) } else { 0 };
            for &n in row[far..before].iter().rev() {
                if !go_on(n) {
                    break;
                }
            }
        }
    }
}

/// Plain backtracking, kept only for `hom3nfe webguards` to prove `matches` the same on random
/// trees and selectors.
pub fn matches_plain(dom: &Dom, i: usize, sel: &Selector, part: usize) -> bool {
    let (cpd, comb) = &sel.parts[part];
    if !match_compound(dom, i, cpd) {
        return false;
    }
    if part == 0 {
        return true;
    }
    match comb {
        '>' => match dom.nodes[i].parent {
            Some(p) => matches_plain(dom, p, sel, part - 1),
            None => false,
        },
        ' ' => {
            let mut p = dom.nodes[i].parent;
            while let Some(pp) = p {
                let tag = dom.nodes[pp].tag.as_str();
                if tag == "root" || tag == "frag" {
                    break;
                }
                if matches_plain(dom, pp, sel, part - 1) {
                    return true;
                }
                p = dom.nodes[pp].parent;
            }
            false
        }
        '+' => match prev_el(dom, i) {
            Some(s) => matches_plain(dom, s, sel, part - 1),
            None => false,
        },
        _ => {
            let mut s = prev_el(dom, i);
            while let Some(ss) = s {
                if matches_plain(dom, ss, sel, part - 1) {
                    return true;
                }
                s = prev_el(dom, ss);
            }
            false
        }
    }
}

// ------------------------------------------------------------------ the cascade

pub struct Styler {
    /// (selector, specificity, order, declarations, from the browser's own sheet)
    pub rules: Vec<(Selector, [u32; 3], usize, Vec<(String, String, bool)>, bool)>,
    /// properties whose winning declaration came from the browser's own sheet, per declared()
    pub last_ua: std::cell::RefCell<Vec<String>>,
    /// the rules by what their last part needs an element to have (its id, a class, its tag),
    /// by their number: an element is tried only against those it could match, and the rest
    by_id: std::collections::HashMap<String, Vec<usize>>,
    by_class: std::collections::HashMap<String, Vec<usize>>,
    by_tag: std::collections::HashMap<String, Vec<usize>>,
    rest: Vec<usize>,
    /// past MATCH_BUDGET: the rest of the page gets the browser's own sheet only
    pub cut: std::cell::Cell<bool>,
    /// the page's <meta name="color-scheme">: html's color-scheme where no rule gives it one
    meta_scheme: std::cell::RefCell<Option<String>>,
}

impl Styler {
    /// The browser's own sheet first, then the page's sheets in document order.
    pub fn new(sheets: &[String], panel: &Panel) -> Styler {
        let mut rules = Vec::new();
        let ua = parse_css(UA_CSS, 0, panel);
        let mut order = ua.len();
        for r in ua.iter() {
            for sel in split_top(&r.head, ',') {
                if let Some(s) = parse_selector(&sel) {
                    let spec = s.spec;
                    rules.push((s, spec, r.order, r.decls.clone(), true));
                }
            }
        }
        for text in sheets.iter() {
            let parsed = parse_css(text, order, panel);
            order += parsed.len();
            for r in parsed.iter() {
                for sel in split_top(&r.head, ',') {
                    if let Some(s) = parse_selector(&sel) {
                        let spec = s.spec;
                        rules.push((s, spec, r.order, r.decls.clone(), false));
                    }
                }
            }
        }
        WORK.with(|w| w.set(0));
        let mut st = Styler { rules, last_ua: std::cell::RefCell::new(Vec::new()), by_id: Default::default(), by_class: Default::default(), by_tag: Default::default(), rest: Vec::new(), cut: std::cell::Cell::new(false), meta_scheme: std::cell::RefCell::new(None) };
        for (k, r) in st.rules.iter().enumerate() {
            match r.0.parts.last() {
                Some((c, _)) if c.ids.len() == 1 => st.by_id.entry(c.ids[0].clone()).or_default().push(k),
                Some((c, _)) if !c.classes.is_empty() => st.by_class.entry(c.classes[0].clone()).or_default().push(k),
                Some((c, _)) if !c.tag.is_empty() => st.by_tag.entry(c.tag.clone()).or_default().push(k),
                _ => st.rest.push(k),
            }
        }
        st
    }

    /// The numbers of the rules an element could match, in order.
    fn candidates(&self, el: &Rec) -> Vec<usize> {
        let mut out = self.rest.clone();
        if let Some(v) = el.attr("id").and_then(|id| self.by_id.get(id)) {
            out.extend_from_slice(v);
        }
        for w in el.classes.iter() {
            if let Some(v) = self.by_class.get(w.as_str()) {
                out.extend_from_slice(v);
            }
        }
        if let Some(v) = self.by_tag.get(el.tag.as_str()) {
            out.extend_from_slice(v);
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The declared value of every styled property on one element: (name, value, important),
    /// importance first, then specificity, then order (the browser's sheet before the page's).
    pub fn declared(&self, dom: &Dom, i: usize) -> Vec<(String, String, bool)> {
        self.declared_all(dom, i).0
    }

    /// The element's declared values, and those of its ::before and ::after (None when no rule
    /// names that pseudo-element): one pass over the rules that could match it.
    pub fn declared_all(&self, dom: &Dom, i: usize) -> DeclaredAll {
        type Hit<'r> = (bool, [u32; 3], usize, &'r Vec<(String, String, bool)>);
        let mut hits: Vec<Hit> = Vec::new();
        let mut pe_hits: [Vec<Hit>; 2] = [Vec::new(), Vec::new()];
        if !self.cut.get() && WORK.with(|w| w.get()) > MATCH_BUDGET {
            self.cut.set(true);
        }
        let cut = self.cut.get();
        for k in self.candidates(&dom.nodes[i]) {
            let (sel, spec, order, decls, ua) = &self.rules[k];
            if cut && !*ua {
                continue;
            }
            if matches(dom, i, sel, sel.parts.len() - 1) {
                match sel.parts.last().map(|p| p.0.pe).unwrap_or(0) {
                    0 => hits.push((!*ua, *spec, *order, decls)),
                    pe => pe_hits[(pe - 1) as usize & 1].push((!*ua, *spec, *order, decls)),
                }
            }
        }
        // a pseudo-element's own cascade: the same order, nothing of the element's style attribute
        let mut pes: [Option<Vec<(String, String, bool)>>; 2] = [None, None];
        for (k, ph) in pe_hits.iter_mut().enumerate() {
            if ph.is_empty() {
                continue;
            }
            ph.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
            let mut out: Vec<(String, String, bool)> = Vec::new();
            for (_, _, _, decls) in ph.iter() {
                for (n, v, imp) in decls.iter() {
                    match out.iter_mut().find(|(o, _, _)| o == n) {
                        Some(slot) => {
                            if *imp || !slot.2 {
                                slot.1 = v.clone();
                                slot.2 = *imp;
                            }
                        }
                        None => out.push((n.clone(), v.clone(), *imp)),
                    }
                }
            }
            pes[k] = Some(out);
        }
        // what the matched rules cost to sort and apply counts too
        let applied: usize = hits.iter().chain(pe_hits[0].iter()).chain(pe_hits[1].iter()).map(|h| 1 + h.3.len()).sum();
        WORK.with(|w| w.set(w.get() + 4 * applied as u64));
        hits.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
        let mut out: Vec<(String, String, bool)> = Vec::new();
        let mut ua_props: Vec<String> = Vec::new();
        // an svg's and an image's width and height attributes: its width and height, under
        // every author rule (presentational hints: after the browser's own sheet, before the page's)
        let hints = pres_hints(&dom.nodes[i]);
        let mut hinted = hints.is_empty();
        let apply_hints = |out: &mut Vec<(String, String, bool)>, ua_props: &mut Vec<String>| {
            for (k, v) in hints.iter() {
                match out.iter_mut().find(|(n, _, _)| n == k) {
                    Some(slot) => {
                        if !slot.2 {
                            slot.1 = v.clone();
                        }
                    }
                    None => out.push((k.clone(), v.clone(), false)),
                }
                ua_props.retain(|p| p != k);
            }
        };
        for (not_ua, _, _, decls) in hits.iter() {
            if *not_ua && !hinted {
                apply_hints(&mut out, &mut ua_props);
                hinted = true;
            }
            for (k, v, imp) in decls.iter() {
                let mut took = false;
                match out.iter_mut().find(|(n, _, _)| n == k) {
                    Some(slot) => {
                        if *imp || !slot.2 {
                            slot.1 = v.clone();
                            slot.2 = *imp;
                            took = true;
                        }
                    }
                    None => {
                        out.push((k.clone(), v.clone(), *imp));
                        took = true;
                    }
                }
                if took {
                    if !*not_ua {
                        if !ua_props.contains(k) {
                            ua_props.push(k.clone());
                        }
                    } else {
                        ua_props.retain(|p| p != k);
                    }
                    if k == "font" {
                        font_resets(&mut out, *imp, &mut ua_props);
                    }
                    if k == "background" {
                        bg_resets(&mut out, *imp, &mut ua_props);
                    }
                }
            }
        }
        if !hinted {
            apply_hints(&mut out, &mut ua_props);
        }
        *self.last_ua.borrow_mut() = ua_props;
        // the element's own style attribute, last
        if let Some(inline) = dom.nodes[i].attr("style") {
            for d in split_decls(inline) {
                let ci = match d.find(':') {
                    Some(c) => c,
                    None => continue,
                };
                let k = d[..ci].trim().to_ascii_lowercase();
                let mut v = d[ci + 1..].trim().to_string();
                let imp = v.to_ascii_lowercase().ends_with("!important");
                if imp {
                    v = v[..v.len() - 10].trim().to_string();
                }
                if !styled(&k) {
                    continue;
                }
                let font = k == "font";
                let back = k == "background";
                let took = match out.iter_mut().find(|(n, _, _)| *n == k) {
                    Some(slot) => {
                        if imp || !slot.2 {
                            slot.1 = v;
                            slot.2 = imp;
                            true
                        } else {
                            false
                        }
                    }
                    None => {
                        out.push((k, v, imp));
                        true
                    }
                };
                if took && (font || back) {
                    let mut ua_props = self.last_ua.borrow().clone();
                    if font {
                        font_resets(&mut out, imp, &mut ua_props);
                    } else {
                        bg_resets(&mut out, imp, &mut ua_props);
                    }
                    *self.last_ua.borrow_mut() = ua_props;
                }
            }
        }
        (out, pes)
    }
}

/// The font shorthand sets every part of the font: what was said of its parts before it gives
/// way (a field's inline `font: 12px monospace` over a sheet's `input { font-size: 16px }` is
/// 12px), unless that was important and the shorthand is not.
fn font_resets(out: &mut Vec<(String, String, bool)>, imp: bool, ua_props: &mut Vec<String>) {
    const PARTS: [&str; 5] = ["font-size", "font-family", "font-weight", "font-style", "line-height"];
    let gone: Vec<String> = out.iter().filter(|(n, _, i)| PARTS.contains(&n.as_str()) && (imp || !*i)).map(|(n, _, _)| n.clone()).collect();
    out.retain(|(n, _, _)| !gone.contains(n));
    ua_props.retain(|p| !gone.contains(p));
}

/// The background shorthand sets every part of the background: what was said of its parts
/// before it gives way, unless that was important and the shorthand is not (a later
/// `background: url(a) no-repeat` drops an earlier `background-size: cover`, as in a browser).
/// Model: hom3os_screens._bg_resets.
fn bg_resets(out: &mut Vec<(String, String, bool)>, imp: bool, ua_props: &mut Vec<String>) {
    const PARTS: [&str; 8] = ["background-image", "background-color", "background-size", "background-position", "background-repeat", "background-attachment", "background-origin", "background-clip"];
    let gone: Vec<String> = out.iter().filter(|(n, _, i)| PARTS.contains(&n.as_str()) && (imp || !*i)).map(|(n, _, _)| n.clone()).collect();
    out.retain(|(n, _, _)| !gone.contains(n));
    ua_props.retain(|p| !gone.contains(p));
}

/// A background-image made only of hard-stop line gradients, as a page draws a grid:
/// `linear-gradient(colour 1px, transparent 1px)` a line along the top of each tile, with 90deg
/// (to right) down its left, with 0deg (to top) along its bottom, with 270deg (to left) down its
/// right; each line (place, thickness in CSS px, colour). None for anything else.
pub fn line_pattern(v: &str, em: f64, panel: &Panel) -> Option<Vec<(u8, f64, Rgba)>> {
    let mut out = Vec::new();
    for piece in split_top(v.trim(), ',') {
        let low = piece.trim().to_ascii_lowercase();
        let inner = low.strip_prefix("linear-gradient(")?.strip_suffix(')')?;
        let mut args = split_top(inner, ',');
        let first = args.first()?.trim().to_string();
        let place = match first.as_str() {
            "to bottom" | "180deg" => Some(0u8),
            "to right" | "90deg" => Some(1),
            "to top" | "0deg" | "360deg" => Some(2),
            "to left" | "270deg" => Some(3),
            _ => None,
        };
        let place = match place {
            Some(p) => {
                args.remove(0);
                p
            }
            None if first.starts_with("to ") || first.ends_with("deg") || first.ends_with("turn") || first.ends_with("rad") => return None,
            None => 0,
        };
        if args.len() != 2 {
            return None;
        }
        let stop = |a: &str| -> Option<(Rgba, f64)> {
            let ws = split_top(a.trim(), ' ');
            if ws.len() != 2 {
                return None;
            }
            Some((parse_color(&ws[0])?, length(&ws[1], em, em, panel)?))
        };
        // the line's colour up to its thickness, then nothing (a fade after it is left out)
        let (c, t) = stop(&args[0])?;
        let (c2, _) = stop(&args[1])?;
        if c2.3 > 0.0 || t <= 0.0 {
            return None;
        }
        if c.3 > 0.0 {
            out.push((place, t, c));
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// text-shadow: each shadow's x, y and blur (CSS px) and colour (None: the text's own), the
/// first on top; none for `none` or one that is not two or three lengths and a colour.
pub fn text_shadows_of(v: &str, em: f64, panel: &Panel) -> Vec<(f64, f64, f64, Option<Rgba>)> {
    let mut out = Vec::new();
    let low = v.trim().to_ascii_lowercase();
    if low == "none" {
        return out;
    }
    'each: for part in split_top(&low, ',') {
        let (mut lens, mut col) = (Vec::new(), None);
        for t in split_top(part.trim(), ' ') {
            if let Some(c) = parse_color(&t) {
                col = Some(c);
            } else if let Some(l) = length(&t, em, em, panel) {
                lens.push(l);
            } else {
                continue 'each;
            }
        }
        if lens.len() < 2 || lens.len() > 3 {
            continue;
        }
        if col.map(|c| c.3 <= 0.0).unwrap_or(false) {
            continue;
        }
        out.push((lens[0], lens[1], lens.get(2).copied().unwrap_or(0.0).max(0.0), col));
    }
    out
}

/// A length in a gradient or a background's size and place: a percentage, CSS px, or a calc() of
/// both (CSS px plus a percentage: `calc(100% - 6px)`, a rivet in a plate's corner).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GLen {
    Pct(f64),
    Px(f64),
    Lin(f64, f64),
}

/// Which way a linear gradient goes: an angle (0 up, 90 right), or toward a corner (x and y
/// signs: 1 right or down, -1 left or up), whose angle depends on the box's shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GDir {
    Deg(f64),
    Corner(i8, i8),
}

/// How big a radial gradient's ending shape is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RSize {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
    /// a circle's radius (both the same), or an ellipse's two
    Len(GLen, GLen),
}

/// One background-image layer that is a gradient, as written: linear (its direction) or radial
/// (circle or not, its size, its centre), repeating or not, and its colour stops (each colour and
/// where it is, if the page says).
#[derive(Clone, Debug, PartialEq)]
pub struct Grad {
    pub dir: GDir,
    pub radial: Option<(bool, RSize, GLen, GLen)>,
    pub repeating: bool,
    pub stops: Vec<(Rgba, Option<GLen>)>,
    /// which layer of the background it is (the top one 0), for that layer's size and place
    pub layer: usize,
}

/// A gradient length: a percentage, or a length in CSS px.
fn glen(t: &str, em: f64, panel: &Panel) -> Option<GLen> {
    let t = t.trim();
    let low = t.to_ascii_lowercase();
    if low.starts_with("calc(") && low.ends_with(')') {
        return calc_lin(&low[5..low.len() - 1], em, panel).filter(|(a, p)| a.is_finite() && p.is_finite()).map(|(a, p)| GLen::Lin(a, p));
    }
    if let Some(p) = t.strip_suffix('%') {
        return p.trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(GLen::Pct);
    }
    length(t, em, em, panel).filter(|v| v.is_finite()).map(GLen::Px)
}

/// An angle in degrees (deg, grad, rad, turn), or None.
fn angle_deg(t: &str) -> Option<f64> {
    let t = t.trim();
    let (num, k) = if let Some(n) = t.strip_suffix("deg") {
        (n, 1.0)
    } else if let Some(n) = t.strip_suffix("grad") {
        (n, 0.9)
    } else if let Some(n) = t.strip_suffix("rad") {
        (n, 180.0 / std::f64::consts::PI)
    } else if let Some(n) = t.strip_suffix("turn") {
        (n, 360.0)
    } else {
        return None;
    };
    num.trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v * k)
}

/// background(-image)'s gradient layers, the top one first (a url, a colour and anything else
/// are not gradients): linear and radial ones, repeating or not, as a browser reads them.
pub fn grads_of(v: &str, em: f64, panel: &Panel) -> Vec<Grad> {
    let mut out = Vec::new();
    for (li, layer) in split_top(v, ',').iter().enumerate() {
        // the layer's picture: its gradient among the shorthand's other words (a colour, a place)
        let Some(img) = layer_image(layer) else { continue };
        let low = img.to_ascii_lowercase();
        let (repeating, radial, open) = if low.starts_with("repeating-linear-gradient(") {
            (true, false, 25)
        } else if low.starts_with("linear-gradient(") {
            (false, false, 15)
        } else if low.starts_with("repeating-radial-gradient(") {
            (true, true, 25)
        } else if low.starts_with("radial-gradient(") {
            (false, true, 15)
        } else {
            continue;
        };
        let Some(body) = balanced(&low, open) else { continue };
        let inner = &body[1..body.len() - 1];
        let mut args = split_top(inner, ',');
        if args.is_empty() {
            continue;
        }
        let first_tok = split_top(&args[0], ' ').into_iter().next().unwrap_or_default();
        let mut dir = GDir::Deg(180.0);
        let mut shape: Option<(bool, RSize, GLen, GLen)> = None;
        if radial {
            let (mut circle, mut size, mut lens, mut at, mut seen) = (None, None, Vec::new(), (GLen::Pct(50.0), GLen::Pct(50.0)), false);
            if parse_color(&first_tok).is_none() {
                let toks = split_top(&args[0], ' ');
                let cut = toks.iter().position(|t| t == "at").unwrap_or(toks.len());
                for t in toks[..cut].iter() {
                    match t.as_str() {
                        "circle" => circle = Some(true),
                        "ellipse" => circle = Some(false),
                        "closest-side" => size = Some(RSize::ClosestSide),
                        "farthest-side" => size = Some(RSize::FarthestSide),
                        "closest-corner" => size = Some(RSize::ClosestCorner),
                        "farthest-corner" => size = Some(RSize::FarthestCorner),
                        _ => {
                            if let Some(l) = glen(t, em, panel) {
                                lens.push(l);
                            }
                        }
                    }
                }
                if cut < toks.len() {
                    let ps: Vec<&str> = toks[cut + 1..].iter().map(|s| s.as_str()).collect();
                    let kw = |t: &str| -> Option<GLen> {
                        match t {
                            "left" | "top" => Some(GLen::Pct(0.0)),
                            "center" => Some(GLen::Pct(50.0)),
                            "right" | "bottom" => Some(GLen::Pct(100.0)),
                            _ => glen(t, em, panel),
                        }
                    };
                    match ps.len() {
                        0 => {}
                        1 => {
                            if ps[0] == "top" || ps[0] == "bottom" {
                                at = (GLen::Pct(50.0), kw(ps[0]).unwrap_or(GLen::Pct(50.0)));
                            } else {
                                at = (kw(ps[0]).unwrap_or(GLen::Pct(50.0)), GLen::Pct(50.0));
                            }
                        }
                        _ => {
                            let (a, b) = if ps[0] == "top" || ps[0] == "bottom" || ps[1] == "left" || ps[1] == "right" { (ps[1], ps[0]) } else { (ps[0], ps[1]) };
                            at = (kw(a).unwrap_or(GLen::Pct(50.0)), kw(b).unwrap_or(GLen::Pct(50.0)));
                        }
                    }
                }
                seen = true;
            }
            if seen {
                args.remove(0);
            }
            let circle = circle.unwrap_or(lens.len() == 1);
            let size = match size {
                Some(s) => s,
                None => match (lens.first(), lens.get(1)) {
                    (Some(a), Some(b)) if !circle => RSize::Len(*a, *b),
                    (Some(a), _) => RSize::Len(*a, *a),
                    _ => RSize::FarthestCorner,
                },
            };
            shape = Some((circle, size, at.0, at.1));
        } else if let Some(d) = args[0].strip_prefix("to ") {
            let ws: Vec<&str> = d.split_whitespace().collect();
            let (mut sx, mut sy) = (0i8, 0i8);
            for w in ws.iter() {
                match *w {
                    "left" => sx = -1,
                    "right" => sx = 1,
                    "top" => sy = -1,
                    "bottom" => sy = 1,
                    _ => {}
                }
            }
            dir = match (sx, sy) {
                (0, -1) => GDir::Deg(0.0),
                (1, 0) => GDir::Deg(90.0),
                (0, 1) => GDir::Deg(180.0),
                (-1, 0) => GDir::Deg(270.0),
                (0, 0) => GDir::Deg(180.0),
                (x, y) => GDir::Corner(x, y),
            };
            args.remove(0);
        } else if let Some(a) = angle_deg(&args[0]) {
            dir = GDir::Deg(a);
            args.remove(0);
        }
        let mut stops: Vec<(Rgba, Option<GLen>)> = Vec::new();
        for a in args.iter() {
            let toks = split_top(a, ' ');
            let Some(c) = toks.first().and_then(|t| parse_color(t)) else { continue };
            let ps: Vec<GLen> = toks[1..].iter().filter_map(|t| glen(t, em, panel)).take(2).collect();
            match ps.len() {
                0 => stops.push((c, None)),
                1 => stops.push((c, Some(ps[0]))),
                _ => {
                    stops.push((c, Some(ps[0])));
                    stops.push((c, Some(ps[1])));
                }
            }
        }
        if stops.len() >= 2 {
            out.push(Grad { dir, radial: shape, repeating, stops, layer: li });
        }
    }
    out
}

/// A gradient layer as text, the same from the server module (csscheck).
pub fn grad_text(g: &Grad) -> String {
    let gl = |l: &GLen| match l {
        GLen::Pct(v) => format!("p{:.2}", v),
        GLen::Px(v) => format!("x{:.2}", v),
        GLen::Lin(a, p) => format!("c{:.2},{:.2}", a, p),
    };
    let head = match g.radial {
        None => match g.dir {
            GDir::Deg(d) => format!("lin:deg={:.2}", d),
            GDir::Corner(x, y) => format!("lin:corner={},{}", x, y),
        },
        Some((circle, size, ax, ay)) => {
            let sz = match size {
                RSize::ClosestSide => "cs".to_string(),
                RSize::FarthestSide => "fs".to_string(),
                RSize::ClosestCorner => "cc".to_string(),
                RSize::FarthestCorner => "fc".to_string(),
                RSize::Len(a, b) => format!("L:{},{}", gl(&a), gl(&b)),
            };
            format!("rad:circle={}|size={}|at={},{}", if circle { 1 } else { 0 }, sz, gl(&ax), gl(&ay))
        }
    };
    let stops: Vec<String> = g.stops.iter().map(|(c, p)| format!("{},{},{},{:.2}@{}", c.0, c.1, c.2, c.3, p.as_ref().map(|l| gl(l)).unwrap_or_else(|| "-".to_string()))).collect();
    format!("{}|rep={}|stops={}|layer={}", head, if g.repeating { 1 } else { 0 }, stops.join(";"), g.layer)
}

/// The colour a background shorthand's last layer gives (its words other than its picture), else
/// None. Model: hom3os_screens._layer_color.
pub fn layer_color(layer: &str) -> Option<Rgba> {
    let flat = layer.replace(['\n', '\t', '\r'], " ");
    split_top(&flat, ' ').into_iter().find_map(|t| {
        let l = t.to_ascii_lowercase();
        if l.starts_with("url(") || l.contains("gradient(") {
            None
        } else {
            parse_color(&t)
        }
    })
}

/// A background layer's picture: the word of it that is a gradient or a url(), else None (a
/// layer of the shorthand also holds its colour, its place, its size and how it repeats).
/// Model: hom3os_screens._layer_image.
pub fn layer_image(layer: &str) -> Option<String> {
    let flat = layer.replace(['\n', '\t', '\r'], " ");
    split_top(&flat, ' ').into_iter().find(|t| {
        let l = t.to_ascii_lowercase();
        l.starts_with("url(") || ["linear-gradient(", "radial-gradient(", "repeating-linear-gradient(", "repeating-radial-gradient("].iter().any(|p| l.starts_with(p))
    })
}

/// One background layer's geometry, as written: its size, where it is placed, how it repeats,
/// the box it is placed in and the box it is drawn in, whether it is fixed to the viewport.
/// Model: hom3os_screens._bg_geo (dicts).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BgGeo {
    /// background-size: 0 as w and h say (None: auto), 1 contain, 2 cover
    pub fit: u8,
    pub w: Option<GLen>,
    pub h: Option<GLen>,
    /// background-position across and down: from the far side (right, bottom) or not, how far
    pub x: (bool, GLen),
    pub y: (bool, GLen),
    /// background-repeat across and down: 0 repeat, 1 no-repeat, 2 round, 3 space
    pub rep: (u8, u8),
    /// background-origin: 0 padding-box, 1 border-box, 2 content-box
    pub origin: u8,
    /// background-clip: 0 border-box, 1 padding-box, 2 content-box
    pub clip: u8,
    /// background-attachment: fixed
    pub fixed: bool,
}

/// A layer's geometry when nothing is said of it.
pub const BG_GEO: BgGeo = BgGeo { fit: 0, w: None, h: None, x: (false, GLen::Pct(0.0)), y: (false, GLen::Pct(0.0)), rep: (0, 0), origin: 0, clip: 0, fixed: false };

/// background-size: cover, contain, or one or two of a length, a percentage or auto (the second
/// auto when not said). Model: hom3os_screens._bg_size.
fn bg_size_of(t: &str, em: f64, panel: &Panel) -> Option<(u8, Option<GLen>, Option<GLen>)> {
    let low = t.trim().to_ascii_lowercase();
    match low.as_str() {
        "cover" => return Some((2, None, None)),
        "contain" => return Some((1, None, None)),
        _ => {}
    }
    let ws = split_top(&low, ' ');
    if ws.is_empty() || ws.len() > 2 {
        return None;
    }
    let one = |w: &str| -> Option<Option<GLen>> {
        if w == "auto" {
            return Some(None);
        }
        let l = glen(w, em, panel)?;
        let v = match l {
            GLen::Pct(v) | GLen::Px(v) => v,
            GLen::Lin(..) => 0.0,
        };
        if v < 0.0 {
            None
        } else {
            Some(Some(l))
        }
    };
    let a = one(&ws[0])?;
    let b = if ws.len() == 2 { one(&ws[1])? } else { None };
    Some((0, a, b))
}

/// background-position from its words: one or two (a keyword or a length each), or three or
/// four (keywords each with the length it is offset by, center alone); each axis (from the far
/// side, how far). None for what is not a position. Model: hom3os_screens._bg_pos.
fn bg_pos_of(ws: &[String], em: f64, panel: &Panel) -> Option<((bool, GLen), (bool, GLen))> {
    let kw = |w: &str| matches!(w, "left" | "right" | "top" | "bottom" | "center");
    let mid = (false, GLen::Pct(50.0));
    let val = |w: &str| -> Option<(bool, GLen)> {
        match w {
            "left" | "top" => Some((false, GLen::Pct(0.0))),
            "right" | "bottom" => Some((false, GLen::Pct(100.0))),
            "center" => Some(mid),
            _ => glen(w, em, panel).map(|l| (false, l)),
        }
    };
    match ws.len() {
        1 => {
            let w = ws[0].as_str();
            let v = val(w)?;
            Some(if w == "top" || w == "bottom" { (mid, v) } else { (v, mid) })
        }
        2 => {
            let (a, b) = (ws[0].as_str(), ws[1].as_str());
            let swap = a == "top" || a == "bottom" || b == "left" || b == "right";
            let (h, v) = if swap { (b, a) } else { (a, b) };
            if h == "top" || h == "bottom" || v == "left" || v == "right" {
                return None;
            }
            Some((val(h)?, val(v)?))
        }
        3 | 4 => {
            // (keyword, its offset): the sides first, center where an axis is left
            let mut pairs: Vec<(&str, Option<GLen>)> = Vec::new();
            let mut i = 0;
            while i < ws.len() {
                let k = ws[i].as_str();
                if !kw(k) {
                    return None;
                }
                let mut off = None;
                if i + 1 < ws.len() && !kw(&ws[i + 1]) {
                    if k == "center" {
                        return None;
                    }
                    off = Some(glen(&ws[i + 1], em, panel)?);
                    i += 1;
                }
                pairs.push((k, off));
                i += 1;
            }
            let (mut hx, mut vy): (Option<(bool, GLen)>, Option<(bool, GLen)>) = (None, None);
            for (k, off) in pairs.iter() {
                let far = *k == "right" || *k == "bottom";
                let v = match off {
                    Some(o) => (far, *o),
                    None => (false, GLen::Pct(if far { 100.0 } else { 0.0 })),
                };
                match *k {
                    "left" | "right" => {
                        if hx.is_some() {
                            return None;
                        }
                        hx = Some(v);
                    }
                    "top" | "bottom" => {
                        if vy.is_some() {
                            return None;
                        }
                        vy = Some(v);
                    }
                    _ => {}
                }
            }
            for (k, _) in pairs.iter() {
                if *k == "center" {
                    if hx.is_none() {
                        hx = Some(mid);
                    } else if vy.is_none() {
                        vy = Some(mid);
                    } else {
                        return None;
                    }
                }
            }
            Some((hx.unwrap_or(mid), vy.unwrap_or(mid)))
        }
        _ => None,
    }
}

/// background-repeat: repeat-x, repeat-y, or one or two of repeat, no-repeat, round, space
/// (across, down: 0 repeat, 1 no-repeat, 2 round, 3 space). Model: hom3os_screens._bg_rep.
fn bg_rep_of(ws: &[String]) -> Option<(u8, u8)> {
    let one = |w: &str| match w {
        "repeat" => Some(0u8),
        "no-repeat" => Some(1),
        "round" => Some(2),
        "space" => Some(3),
        _ => None,
    };
    match ws.len() {
        1 => match ws[0].as_str() {
            "repeat-x" => Some((0, 1)),
            "repeat-y" => Some((1, 0)),
            w => one(w).map(|k| (k, k)),
        },
        2 => Some((one(&ws[0])?, one(&ws[1])?)),
        _ => None,
    }
}

/// A layer's words at its top level, lower case, each slash a word of its own.
fn layer_words(layer: &str) -> Vec<String> {
    let flat = layer.replace(['\n', '\t', '\r'], " ").to_ascii_lowercase();
    let mut out = Vec::new();
    for t in split_top(&flat, ' ') {
        if t.contains('(') {
            // a function (the picture, a colour): one word, slashes and all
            out.push(t);
            continue;
        }
        let mut first = true;
        for part in t.split('/') {
            if !first {
                out.push("/".to_string());
            }
            first = false;
            if !part.is_empty() {
                out.push(part.to_string());
            }
        }
    }
    out
}

/// One layer of the background shorthand: what it says of the layer's geometry (its place, then
/// after a slash its size; how it repeats; whether it is fixed; one box it is placed and drawn in,
/// or the two). Model: hom3os_screens._bg_layer_geo.
fn bg_layer_geo(layer: &str, em: f64, panel: &Panel) -> BgGeo {
    let mut g = BG_GEO;
    let (mut pos, mut size, mut rep): (Vec<String>, Vec<String>, Vec<String>) = (Vec::new(), Vec::new(), Vec::new());
    let mut boxes = 0;
    let mut sizing = false;
    for t in layer_words(layer) {
        let w = t.as_str();
        if w == "/" {
            sizing = true;
            continue;
        }
        if sizing {
            if size.len() < 2 && (w == "auto" || w == "cover" || w == "contain" || glen(w, em, panel).is_some()) {
                size.push(t.clone());
                if w == "cover" || w == "contain" {
                    sizing = false;
                }
                continue;
            }
            sizing = false;
        }
        match w {
            "repeat" | "no-repeat" | "repeat-x" | "repeat-y" | "round" | "space" => rep.push(t.clone()),
            "fixed" => g.fixed = true,
            "scroll" | "local" => {}
            "border-box" | "padding-box" | "content-box" => {
                let (o, c) = match w {
                    "border-box" => (1, 0),
                    "padding-box" => (0, 1),
                    _ => (2, 2),
                };
                if boxes == 0 {
                    g.origin = o;
                }
                g.clip = c;
                boxes += 1;
            }
            "left" | "right" | "top" | "bottom" | "center" => pos.push(t.clone()),
            _ => {
                if !w.contains('(') && glen(w, em, panel).is_some() {
                    pos.push(t.clone());
                }
            }
        }
    }
    if let Some((x, y)) = bg_pos_of(&pos, em, panel) {
        g.x = x;
        g.y = y;
    }
    if !size.is_empty() {
        if let Some((f, w, h)) = bg_size_of(&size.join(" "), em, panel) {
            g.fit = f;
            g.w = w;
            g.h = h;
        }
    }
    if let Some(r) = bg_rep_of(&rep) {
        g.rep = r;
    }
    g
}

/// Each background layer's geometry, top first: the shorthand's layer by layer, then what the
/// longhands say (their lists repeated over the layers, as a browser repeats them); one for each
/// of `n` layers. Model: hom3os_screens._bg_geos.
pub fn bg_geos(n: usize, short: Option<&str>, longs: [Option<&str>; 6], em: f64, panel: &Panel) -> Vec<BgGeo> {
    let sl: Vec<String> = short.map(|v| split_top(v, ',')).unwrap_or_default();
    let shs: Vec<BgGeo> = sl.iter().map(|l| bg_layer_geo(l, em, panel)).collect();
    let mut out: Vec<BgGeo> = (0..n).map(|i| if shs.is_empty() { BG_GEO } else { shs[i % shs.len()] }).collect();
    // background-size, -position, -repeat, -origin, -clip, -attachment
    for (k, v) in longs.iter().enumerate() {
        let Some(v) = v else { continue };
        let items = split_top(v, ',');
        if items.is_empty() {
            continue;
        }
        for (i, g) in out.iter_mut().enumerate() {
            let item = items[i % items.len()].replace(['\n', '\t', '\r'], " ").to_ascii_lowercase();
            let ws = split_top(&item, ' ');
            match k {
                0 => {
                    if let Some((f, w, h)) = bg_size_of(&item, em, panel) {
                        g.fit = f;
                        g.w = w;
                        g.h = h;
                    }
                }
                1 => {
                    if let Some((x, y)) = bg_pos_of(&ws, em, panel) {
                        g.x = x;
                        g.y = y;
                    }
                }
                2 => {
                    if let Some(r) = bg_rep_of(&ws) {
                        g.rep = r;
                    }
                }
                3 | 4 => {
                    let b = match item.trim() {
                        "border-box" => Some(1u8),
                        "padding-box" => Some(0),
                        "content-box" => Some(2),
                        _ => None,
                    };
                    if let Some(b) = b {
                        if k == 3 {
                            g.origin = b;
                        } else {
                            g.clip = match b {
                                1 => 0,
                                0 => 1,
                                _ => 2,
                            };
                        }
                    }
                }
                _ => g.fixed = item.trim() == "fixed",
            }
        }
    }
    out
}

/// A layer's geometry as text, the same from the server module (csscheck).
pub fn geo_text(g: &BgGeo) -> String {
    let gl = |l: &Option<GLen>| match l {
        Some(GLen::Pct(v)) => format!("p{:.2}", v),
        Some(GLen::Px(v)) => format!("x{:.2}", v),
        Some(GLen::Lin(a, p)) => format!("c{:.2},{:.2}", a, p),
        None => "auto".to_string(),
    };
    let ax = |a: &(bool, GLen)| format!("{}{}", if a.0 { "far:" } else { "" }, gl(&Some(a.1)));
    format!("fit={}|size={},{}|at={},{}|rep={},{}|origin={}|clip={}|fixed={}", g.fit, gl(&g.w), gl(&g.h), ax(&g.x), ax(&g.y), g.rep.0, g.rep.1, g.origin, g.clip, if g.fixed { 1 } else { 0 })
}

/// box-shadow: its outer shadows (x, y, blur, spread in CSS px, colour; the element's text
/// colour when it names none), the first on top; with `inner`, its inset ones instead.
pub fn shadows_of(v: &str, em: f64, color: Option<Rgba>, panel: &Panel, inner: bool) -> Vec<(f64, f64, f64, f64, Rgba)> {
    let mut out = Vec::new();
    let low = v.trim().to_ascii_lowercase();
    if low == "none" {
        return out;
    }
    'each: for part in split_top(&low, ',') {
        let (mut lens, mut col, mut inset) = (Vec::new(), None, false);
        for t in split_top(part.trim(), ' ') {
            let t = t.trim();
            if t.is_empty() {
                continue;
            }
            if t == "inset" {
                inset = true;
            } else if let Some(c) = parse_color(t) {
                col = Some(c);
            } else if let Some(l) = length(t, em, em, panel) {
                lens.push(l);
            } else {
                continue 'each;
            }
        }
        if inset != inner || lens.len() < 2 || lens.len() > 4 {
            continue;
        }
        let c = col.or(color).unwrap_or((0, 0, 0, 1.0));
        if c.3 <= 0.0 {
            continue;
        }
        out.push((lens[0], lens[1], lens.get(2).copied().unwrap_or(0.0).max(0.0), lens.get(3).copied().unwrap_or(0.0), c));
    }
    out
}

/// aspect-ratio: (width over height, whether a picture's own shape comes first: "auto 16/9");
/// None for auto alone or a ratio with a side not above zero. Model: hom3os_screens.aspect_of.
pub fn aspect_of(v: &str) -> Option<(f64, bool)> {
    let v = v.trim().to_ascii_lowercase();
    let auto = v.split_whitespace().any(|w| w == "auto");
    let rest = v.split_whitespace().filter(|w| *w != "auto").collect::<Vec<_>>().join(" ");
    if rest.is_empty() {
        return None;
    }
    let (a, b) = match rest.find('/') {
        Some(k) => (rest[..k].trim(), rest[k + 1..].trim()),
        None => (rest.trim(), "1"),
    };
    let (a, b) = (a.parse::<f64>().ok()?, b.parse::<f64>().ok()?);
    if !(a.is_finite() && b.is_finite()) || a <= 0.0 || b <= 0.0 {
        return None;
    }
    Some((a / b, auto))
}

/// filter: its drop shadow (x, y, blur in CSS px, colour; the text colour when it names none),
/// the first one written; none when it has none (the other filter functions are not drawn).
pub fn drop_shadow_of(v: &str, em: f64, color: Option<Rgba>, panel: &Panel) -> Option<(f64, f64, f64, Rgba)> {
    let low = v.trim().to_ascii_lowercase();
    let at = low.find("drop-shadow(")?;
    let rest = &low[at + "drop-shadow(".len()..];
    // its closing bracket (a colour's own brackets inside it)
    let mut depth = 0;
    let mut end = None;
    for (i, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' if depth == 0 => {
                end = Some(i);
                break;
            }
            ')' => depth -= 1,
            _ => {}
        }
    }
    let inner = &rest[..end?];
    let (mut lens, mut col) = (Vec::new(), None);
    for t in split_top(inner.trim(), ' ') {
        let t = t.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(c) = parse_color(t) {
            col = Some(c);
        } else if let Some(l) = length(t, em, em, panel) {
            lens.push(l);
        } else {
            return None;
        }
    }
    if lens.len() < 2 || lens.len() > 3 {
        return None;
    }
    let c = col.or(color).unwrap_or((0, 0, 0, 1.0));
    if c.3 <= 0.0 {
        return None;
    }
    Some((lens[0], lens[1], lens.get(2).copied().unwrap_or(0.0).max(0.0), c))
}

/// An element's declared values, and its ::before's and ::after's.
pub type DeclaredAll = (Vec<(String, String, bool)>, [Option<Vec<(String, String, bool)>>; 2]);

/// The text a pseudo-element's `content` generates, or None when it generates no box (none,
/// normal, or nothing this engine reads): its strings joined (CSS escapes read: "\2693 " is
/// an anchor), attr(name) the element's attribute; counters and quotes give nothing.
pub fn generated(v: &str, attrs: &[(String, String)]) -> Option<String> {
    let t = v.trim();
    let low = t.to_ascii_lowercase();
    if low.is_empty() || low == "none" || low == "normal" {
        return None;
    }
    let ch: Vec<char> = t.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    let mut any = false;
    while i < ch.len() {
        let c = ch[i];
        if c == '"' || c == '\'' {
            // a string, its escapes read
            let q = c;
            i += 1;
            while i < ch.len() && ch[i] != q {
                if ch[i] == '\\' && i + 1 < ch.len() {
                    i += 1;
                    let mut hex = String::new();
                    while i < ch.len() && hex.len() < 6 && ch[i].is_ascii_hexdigit() {
                        hex.push(ch[i]);
                        i += 1;
                    }
                    if hex.is_empty() {
                        if ch[i] != '\n' {
                            out.push(ch[i]);
                        }
                        i += 1;
                    } else {
                        if let Some(u) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                            if u != '\0' {
                                out.push(u);
                            }
                        }
                        // one white space after a hex escape belongs to it
                        if i < ch.len() && (ch[i] == ' ' || ch[i] == '\t' || ch[i] == '\n') {
                            i += 1;
                        }
                    }
                    continue;
                }
                out.push(ch[i]);
                i += 1;
            }
            i += 1;
            any = true;
        } else if c.is_whitespace() {
            i += 1;
        } else {
            // a function or a word: attr(name) reads the element's attribute; the rest (counter(),
            // open-quote, url()) gives nothing here
            let start = i;
            let mut depth = 0i32;
            while i < ch.len() && (depth > 0 || !ch[i].is_whitespace()) {
                if ch[i] == '(' {
                    depth += 1;
                } else if ch[i] == ')' {
                    depth -= 1;
                }
                i += 1;
            }
            let word: String = ch[start..i].iter().collect();
            let wl = word.to_ascii_lowercase();
            if let Some(name) = wl.strip_prefix("attr(").and_then(|r| r.strip_suffix(')')) {
                let name = name.trim();
                if let Some((_, val)) = attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
                    out.push_str(val);
                }
                any = true;
            } else if wl.starts_with("counter") || wl.ends_with("quote") || wl.starts_with("url(") {
                any = true;
            }
        }
    }
    if any {
        Some(out)
    } else {
        None
    }
}

/// The page's stylesheets in document order: linked files read by `read_href`, then <style>
/// blocks where they stand (bounded in total). Mirrors the server's page_sheets.
pub fn page_sheets(dom: &Dom, root: &El, panel: &Panel, read_href: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    // a new page: its rems are the initial 16px until its root element is styled (media
    // queries are always read in those)
    set_rem_px(ROOT_PX);
    // document order over the El tree (style text lives there)
    let mut sheets: Vec<String> = Vec::new();
    let mut total = 0usize;
    let mut stack: Vec<&El> = vec![root];
    let _ = dom;
    while let Some(el) = stack.pop() {
        let mut text: Option<String> = None;
        if el.tag == "link" && el.attr("rel").unwrap_or("").to_ascii_lowercase().contains("stylesheet") {
            if media_ok(el.attr("media").unwrap_or(""), panel) {
                text = el.attr("href").and_then(|h| read_href(h));
            }
        } else if el.tag == "style" && media_ok(el.attr("media").unwrap_or(""), panel) {
            let t: String = el.kids.iter().filter_map(|k| if let Node::Text(t) = k { Some(t.as_str()) } else { None }).collect();
            text = Some(t);
        }
        if let Some(t) = text {
            if !t.is_empty() {
                total += t.len();
                if total > MAX_CSS_TOTAL {
                    break;
                }
                sheets.push(t);
            }
        }
        for k in el.kids.iter().rev() {
            if let Node::El(c) = k {
                stack.push(c);
            }
        }
    }
    sheets
}

/// A static file for a stylesheet link, as the server reads it: href under one of the
/// (url prefix, folder) pairs, no "..", at most MAX_CSS_FILE bytes.
pub fn read_static(href: &str, dirs: &[(String, String)]) -> Option<String> {
    // a web page in the web window: its stylesheets as the window fetched them
    if crate::browse::sid_of(dirs).is_some() {
        return crate::browse::sheet(dirs, href);
    }
    let href = href.split('?').next().unwrap_or("").split('#').next().unwrap_or("");
    if !href.starts_with('/') || href.contains("..") {
        return None;
    }
    for (prefix, d) in dirs.iter() {
        if !prefix.is_empty() && href.starts_with(&format!("{}/", prefix)) {
            let p = std::path::Path::new(d).join(&href[prefix.len() + 1..]);
            let meta = match std::fs::metadata(&p) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !meta.is_file() || meta.len() as usize > MAX_CSS_FILE {
                return None;
            }
            return std::fs::read(&p).ok().map(|b| String::from_utf8_lossy(&b).to_string());
        }
    }
    None
}

/// For tools/csscheck.py: every element's declared values in document order.
pub fn dump(dom: &Dom, styler: &Styler) -> Value {
    let mut out: Vec<Value> = Vec::new();
    for i in 1..dom.nodes.len() {
        let d = styler.declared(dom, i);
        let mut props: Vec<(String, Value)> = d.into_iter().map(|(k, v, _imp)| (k, Value::Str(v))).collect();
        props.sort_by(|a, b| a.0.cmp(&b.0));
        out.push(Value::Obj(vec![("t".to_string(), Value::Str(dom.nodes[i].tag.clone())), ("d".to_string(), Value::Obj(props))]));
    }
    Value::Arr(out)
}


// ------------------------------------------------------------------ computed values

pub const MAX_VAR_DEPTH: usize = 8;
/// The longest a value may grow by var() (custom properties that hold others many times over
/// would otherwise grow without end).
pub const MAX_VAR_LEN: usize = 256 * 1024;
pub type Rgba = (i32, i32, i32, f64);
const NAMED_COLORS: &[(&str, i32, i32, i32)] = &[
    ("aqua", 0, 255, 255),
    ("beige", 245, 245, 220),
    ("black", 0, 0, 0),
    ("blue", 0, 0, 255),
    ("brown", 165, 42, 42),
    ("coral", 255, 127, 80),
    ("crimson", 220, 20, 60),
    ("cyan", 0, 255, 255),
    ("darkgray", 169, 169, 169),
    ("darkgreen", 0, 100, 0),
    ("darkgrey", 169, 169, 169),
    ("darkorange", 255, 140, 0),
    ("darkred", 139, 0, 0),
    ("darkslategray", 47, 79, 79),
    ("deepskyblue", 0, 191, 255),
    ("dimgray", 105, 105, 105),
    ("dodgerblue", 30, 144, 255),
    ("firebrick", 178, 34, 34),
    ("forestgreen", 34, 139, 34),
    ("fuchsia", 255, 0, 255),
    ("gainsboro", 220, 220, 220),
    ("gold", 255, 215, 0),
    ("goldenrod", 218, 165, 32),
    ("gray", 128, 128, 128),
    ("green", 0, 128, 0),
    ("grey", 128, 128, 128),
    ("indigo", 75, 0, 130),
    ("ivory", 255, 255, 240),
    ("khaki", 240, 230, 140),
    ("lightgray", 211, 211, 211),
    ("lightgrey", 211, 211, 211),
    ("lime", 0, 255, 0),
    ("limegreen", 50, 205, 50),
    ("magenta", 255, 0, 255),
    ("maroon", 128, 0, 0),
    ("midnightblue", 25, 25, 112),
    ("navy", 0, 0, 128),
    ("olive", 128, 128, 0),
    ("orange", 255, 165, 0),
    ("orangered", 255, 69, 0),
    ("pink", 255, 192, 203),
    ("purple", 128, 0, 128),
    ("rebeccapurple", 102, 51, 153),
    ("red", 255, 0, 0),
    ("royalblue", 65, 105, 225),
    ("salmon", 250, 128, 114),
    ("seagreen", 46, 139, 87),
    ("silver", 192, 192, 192),
    ("skyblue", 135, 206, 235),
    ("slategray", 112, 128, 144),
    ("steelblue", 70, 130, 180),
    ("teal", 0, 128, 128),
    ("tomato", 255, 99, 71),
    ("violet", 238, 130, 238),
    ("white", 255, 255, 255),
    ("whitesmoke", 245, 245, 245),
    ("yellow", 255, 255, 0),
];
const INHERITED: &[&str] = &["color", "font-size", "font-weight", "text-transform", "text-align", "visibility"];

/// The computed style of one element, as the server's Styler.style() (its keys, its values).
#[derive(Clone, Default)]
pub struct Computed {
    /// the custom properties in force: shared with the parent's until the element sets one (a
    /// page's sheet can set many on its root, and every element has them)
    pub vars: std::sync::Arc<Vec<(String, String)>>,
    pub fs_set: bool,
    pub font_size: f64,
    pub font_weight: i32,
    pub text_transform: Option<String>,
    pub text_align: Option<String>,
    pub visibility: Option<String>,
    pub color: Option<Rgba>,
    pub bg: Option<Rgba>,
    pub bg_eff: Rgba,
    pub grad: Option<(Rgba, Rgba, String)>,
    /// its gradient layers as written, the top one first (painted over its background colour)
    pub grads: Vec<Grad>,
    /// the colour under them (background-color, or the colour the background shorthand gives)
    pub bgc: Option<Rgba>,
    /// a see-through background as written (its colour and how see-through): a layer laid over
    /// the page is mixed into what is under it
    pub bga: Option<Rgba>,
    /// its background's pictures (url() layers): each with which layer it is (the top one 0)
    pub bg_pics: Vec<(usize, String)>,
    /// each background layer's size, place and repeat (the top one first), for its gradients and
    /// pictures alike
    pub bg_geo: Vec<BgGeo>,
    /// object-fit of a picture: 0 stretched to its box, 1 contain (and scale-down), 2 cover, 3 none
    pub obj_fit: u8,
    /// a picture whose ink the box's background shows through (mask-image: url(): an icon in the
    /// box's colour), with how it fits the box (0 its own size, 1 contain, 2 cover) and whether
    /// it is in the middle
    pub mask_url: Option<String>,
    pub mask_fit: u8,
    pub mask_mid: bool,
    pub bd: Option<Rgba>,
    /// each side's border colour (top, right, bottom, left) where the page says them
    pub bd4: [Option<Rgba>; 4],
    pub r: Option<i32>,
    /// a corner radius given as a percentage of the box (1..=50; 0: none)
    pub rp: u8,
    /// how far the box is faded out, of 255 (opacity below 1; 0: drawn solid)
    pub fade: u8,
    pub hidden: bool,
    /// what the stylesheets say of this element's paint as an SVG shape (name, value), var() resolved
    pub svg: Vec<(String, String)>,
    /// the page said this box has no background of its own (background: none, transparent)
    pub bg_none: bool,
    pub fixed: bool,
    pub display: Option<String>,
    pub flex_direction: String,
    pub flex_wrap: String,
    pub grow: Option<f64>,
    /// where it goes among its flex or grid container's items (order: lowest first, the page's
    /// order among equals)
    pub order: i32,
    /// a scroller that settles on its items sideways (scroll-snap-type x, both or inline):
    /// 1 proximity, 2 mandatory
    pub snap_x: u8,
    /// the edge of an item its scroller settles on sideways (scroll-snap-align): 1 start,
    /// 2 center, 3 end
    pub snap_al: u8,
    pub grid: Option<String>,
    /// where a grid item sits: grid-column (span N, a / b, 1 / -1) or its start and end, lowercase
    pub grid_col: Option<String>,
    /// a grid's rows as written (grid-template-rows), and the row an item sits on (grid-row, or
    /// its start), lowercase
    pub grid_rows: Option<String>,
    pub grid_row: Option<String>,
    pub grid_col_start: Option<String>,
    pub grid_col_end: Option<String>,
    /// clips or scrolls sideways: overflow-x (or overflow's first value): auto, scroll, hidden, clip
    pub ovx: Option<String>,
    /// clips or scrolls down the page: overflow-y (or overflow's second value, or its only one)
    pub ovy: Option<String>,
    /// there but showing nothing (faded or scaled to nothing): keeps its place, cannot be tapped
    pub invisible: bool,
    /// taps pass through it (pointer-events: none, inherited)
    pub inert: bool,
    /// its text stays on one line (white-space: nowrap or pre, inherited)
    pub nowrap: bool,
    /// white space it keeps (white-space, inherited): 0 none kept (normal, nowrap), 2 its spaces
    /// and line ends (pre), 3 the same, lines wrapping (pre-wrap, break-spaces), 4 its line ends
    /// alone (pre-line)
    pub ws: u8,
    /// a word too long for its line may be cut there (overflow-wrap: anywhere or break-word,
    /// word-break: break-all or break-word; inherited); else it is kept whole and runs past
    /// the line's end, as a browser keeps it
    pub wrap_any: bool,
    /// text-overflow: ellipsis (a line cut short at the box's edge ends in an ellipsis)
    pub ellipsis: bool,
    /// a list item's marker (inherited): disc, circle, square, decimal, none and the rest
    pub lst: Option<String>,
    pub gap: Option<f64>,
    pub padding: Option<f64>,
    // the box model and flex, for the layout engine
    pub margin4: [BoxLen; 4],
    pub padding4: [BoxLen; 4],
    pub border4: [f64; 4],
    pub margin_set: bool,
    pub padding_set: bool,
    pub border_set: bool,
    pub fs_own: bool,
    /// a form control whose colour the page set on it (the browser's own otherwise)
    pub color_own: bool,
    pub width: Option<BoxLen>,
    pub height: Option<BoxLen>,
    pub min_width: Option<BoxLen>,
    pub max_width: Option<BoxLen>,
    pub min_height: Option<BoxLen>,
    pub max_height: Option<BoxLen>,
    pub line_height: Option<f64>,
    /// line-height as a bare number (inherited as the number: each element's font scales it)
    pub lh_f: Option<f64>,
    pub border_box: bool,
    pub justify: Option<String>,
    pub align_items: Option<String>,
    pub align_self: Option<String>,
    /// how a grid's items sit across their cells (justify-items, or place-items' second value or
    /// its only one) and how one item does (justify-self, place-self)
    pub justify_items: Option<String>,
    pub justify_self: Option<String>,
    /// how a wrapping flex row's lines share a height taller than they are (normal: evenly)
    pub align_content: Option<String>,
    pub shrink: Option<f64>,
    pub basis: Option<BoxLen>,
    /// width: min-content (1), max-content (2) or fit-content (3); 0 for any other
    pub fit: u8,
    pub row_gap: Option<f64>,
    pub position: Option<String>,
    pub pos_top: Option<BoxLen>,
    pub pos_bottom: Option<BoxLen>,
    pub pos_left: Option<BoxLen>,
    pub pos_right: Option<BoxLen>,
    /// z-index, when given: lower is drawn first; negative goes under its containing block's content
    pub z: Option<i32>,
    /// the move in transform: translate (a percentage is of the box's own size)
    pub tx: Option<BoxLen>,
    pub ty: Option<BoxLen>,
    /// a transform that is more than a move (rotate, scale, skew, matrix, 3D): its functions, as
    /// written, laid out where the box is drawn (xform.rs); its origin (x, y as box lengths of
    /// the box's own size, z in CSS px); the perspective it gives its children (CSS px) and
    /// where their eye is (perspective-origin, of its own size); backface-visibility: hidden;
    /// transform-style: preserve-3d (its turned children keep their depth, not flattened into it)
    pub tf: Vec<TfOp>,
    pub tfo: Option<(BoxLen, BoxLen, f64)>,
    pub persp: Option<f64>,
    pub pso: Option<(BoxLen, BoxLen)>,
    pub bfh: bool,
    pub p3d: bool,
    /// resize: none (a textarea without its grip)
    pub resize_none: bool,
    /// accent-color (inherited): what a checked checkbox or radio button is filled with
    pub accent: Option<Rgba>,
    /// color-scheme (inherited) is dark where the page offers dark: the browser's controls in
    /// its dark colours (and html's: the page's canvas and text)
    pub dark: bool,
    /// appearance: none (a checkbox or radio button drawn as the page styles its box, not by the
    /// browser)
    pub app_none: bool,
    /// aspect-ratio: the shape it prefers (width over height), and whether a picture's own shape
    /// comes first ("auto 16/9")
    pub aspect: Option<(f64, bool)>,
    /// tables: a cell's vertical-align; border-collapse: collapse, border-spacing (CSS px, across
    /// and down) and caption-side: bottom (all three inherited); table-layout: fixed
    pub valign: Option<String>,
    pub collapse: bool,
    pub spacing: Option<(f64, f64)>,
    pub caption_bottom: bool,
    pub table_fixed: bool,
    /// text (all inherited): the font family (0 sans, 1 mono, 2 serif), italic, letter-spacing
    /// (CSS px), the lines drawn with it (1 underline, 2 line-through, 4 overline) and their colour
    pub ff: u8,
    pub italic: bool,
    pub ls: Option<f64>,
    pub deco: u8,
    pub deco_c: Option<Rgba>,
    /// a pseudo-element's `content` as declared (var() resolved); its generated text, when the
    /// box is generated; and an element's ::before and ::after, when it has them
    pub content: Option<String>,
    pub gen: Option<String>,
    /// its outer shadows (box-shadow, the first on top): x, y, blur, spread (CSS px), colour
    pub shadows: Vec<(f64, f64, f64, f64, Rgba)>,
    /// its inner shadows (box-shadow inset), the same way
    pub ishadows: Vec<(f64, f64, f64, f64, Rgba)>,
    /// its drop shadow (filter: drop-shadow): x, y, blur (CSS px), colour
    pub dshadow: Option<(f64, f64, f64, Rgba)>,
    /// its text's shadows (text-shadow, inherited), the first on top: x, y, blur (CSS px) and
    /// colour (None: the text's own)
    pub tsh: Vec<(f64, f64, f64, Option<Rgba>)>,
    /// each side's line (top, right, bottom, left): 0 solid, 1 dashed, 2 dotted
    pub bst: [u8; 4],
    pub before: Option<Box<Computed>>,
    pub after: Option<Box<Computed>>,
}

/// A box length: CSS px, a percentage of the containing block, or auto; a percentage inside
/// calc(), min(), max() or clamp() is kept as written until the layout knows the containing
/// block (worked out against nothing, calc(100% - 2rem) was -32 px and min(100%, 720px) was 0:
/// a box of no width).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BoxLen {
    Px(f64),
    Pct(f64),
    Auto,
    /// a calc() sum: CSS px and a percentage of the containing block
    Lin(f64, f64),
    /// min (0), max (1) or clamp (2) over up to three such sums, and how many there are
    Pick(u8, [(f64, f64); 3], u8),
}

impl BoxLen {
    /// It depends on the containing block (a percentage, alone or inside calc, min, max, clamp).
    pub fn relative(self) -> bool {
        matches!(self, BoxLen::Pct(_) | BoxLen::Lin(_, _) | BoxLen::Pick(_, _, _))
    }
}

impl Default for BoxLen {
    fn default() -> Self {
        BoxLen::Px(0.0)
    }
}

/// A box length as the check prints it.
fn bl_text(x: BoxLen) -> String {
    match box_len_value(x) {
        Value::Str(t) => t,
        _ => String::new(),
    }
}

/// A transform's functions as the check prints them: lengths as box lengths, numbers and
/// angles (radians) to four places.
fn tf_text(ops: &[TfOp]) -> String {
    ops.iter()
        .map(|o| {
            let a: Vec<String> = o
                .args
                .iter()
                .map(|a| match a {
                    TfArg::Len(l) => bl_text(*l),
                    TfArg::Num(n) => format!("{:.4}", n),
                    TfArg::Ang(r) => format!("{:.4}rad", r),
                })
                .collect();
            format!("{}({})", o.name, a.join(","))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn box_len_value(x: BoxLen) -> Value {
    match x {
        BoxLen::Px(p) => Value::Str(format!("{:.2}", p)),
        BoxLen::Pct(p) => Value::Str(format!("{:.2}%", p)),
        BoxLen::Auto => Value::Str("auto".to_string()),
        BoxLen::Lin(a, p) => Value::Str(format!("lin({:.2},{:.2}%)", a, p)),
        BoxLen::Pick(kind, args, n) => {
            let name = match kind {
                0 => "min",
                1 => "max",
                _ => "clamp",
            };
            let n = (n as usize).min(3);
            let parts: Vec<String> = args[..n].iter().map(|t| format!("{:.2}+{:.2}%", t.0, t.1)).collect();
            Value::Str(format!("{}({})", name, parts.join(",")))
        }
    }
}

/// What is inside calc() as (CSS px, percent of the containing block): sums and differences of
/// lengths and percentages, products and quotients by a plain number, brackets and calc()
/// inside them. None when it cannot be read (min(), max() or anything else inside, a length
/// times a length, a plain number where a length belongs).
pub fn calc_lin(expr: &str, em: f64, panel: &Panel) -> Option<(f64, f64)> {
    // tokens: '(' (also "calc("), ')', an operator, or a number with its unit
    #[derive(Clone, PartialEq)]
    enum T {
        Open,
        Close,
        Op(u8),
        Num(String),
    }
    let e = expr.trim().to_ascii_lowercase();
    let b = e.as_bytes();
    let mut toks: Vec<T> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b' ' || c == b'\t' || c == b'\n' || c == b'\r' {
            i += 1;
        } else if c == b'(' {
            toks.push(T::Open);
            i += 1;
        } else if e[i..].starts_with("calc(") {
            toks.push(T::Open);
            i += 5;
        } else if c == b')' {
            toks.push(T::Close);
            i += 1;
        } else if c == b'*' || c == b'/' || c == b'+' || c == b'-' {
            toks.push(T::Op(c));
            i += 1;
        } else if c.is_ascii_digit() || c == b'.' {
            let s0 = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            if i + 1 < b.len() && b[i] == b'e' && (b[i + 1].is_ascii_digit() || ((b[i + 1] == b'+' || b[i + 1] == b'-') && i + 2 < b.len() && b[i + 2].is_ascii_digit())) {
                i += 2;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            while i < b.len() && (b[i].is_ascii_lowercase() || b[i] == b'%') {
                i += 1;
            }
            toks.push(T::Num(e[s0..i].to_string()));
        } else {
            return None;
        }
    }
    // (px, pct, a plain number?)
    type V = (f64, f64, bool);
    struct P<'a> {
        t: &'a [T],
        at: usize,
        em: f64,
        panel: &'a Panel,
        /// operands open now (brackets and signs inside each other): bounded, as a stylesheet
        /// must not run the stack out
        depth: usize,
    }
    impl<'a> P<'a> {
        fn peek(&self) -> Option<&T> {
            self.t.get(self.at)
        }
        fn operand(&mut self) -> Option<V> {
            if self.depth >= 64 {
                return None;
            }
            self.depth += 1;
            let x = self.operand_in();
            self.depth -= 1;
            x
        }
        fn operand_in(&mut self) -> Option<V> {
            let t = self.peek()?.clone();
            self.at += 1;
            match t {
                T::Op(b'-') => self.operand().map(|x| (-x.0, -x.1, x.2)),
                T::Op(b'+') => self.operand(),
                T::Open => {
                    let x = self.total()?;
                    if self.peek() != Some(&T::Close) {
                        return None;
                    }
                    self.at += 1;
                    Some(x)
                }
                T::Num(n) => {
                    let k = n.find(|ch: char| ch.is_ascii_lowercase() || ch == '%').unwrap_or(n.len());
                    let num: f64 = n[..k].parse().ok()?;
                    match &n[k..] {
                        "" => Some((num, 0.0, true)),
                        "%" => Some((0.0, num, false)),
                        _ => length(&n, self.em, 0.0, self.panel).map(|x| (x, 0.0, false)),
                    }
                }
                _ => None,
            }
        }
        fn product(&mut self) -> Option<V> {
            let mut x = self.operand()?;
            while let Some(T::Op(op)) = self.peek().cloned() {
                if op != b'*' && op != b'/' {
                    break;
                }
                self.at += 1;
                let y = self.operand()?;
                if op == b'*' {
                    if x.2 {
                        x = (y.0 * x.0, y.1 * x.0, y.2);
                    } else if y.2 {
                        x = (x.0 * y.0, x.1 * y.0, false);
                    } else {
                        return None;
                    }
                } else {
                    if !y.2 || y.0 == 0.0 {
                        return None;
                    }
                    x = (x.0 / y.0, x.1 / y.0, x.2);
                }
            }
            Some(x)
        }
        fn total(&mut self) -> Option<V> {
            let mut x = self.product()?;
            while let Some(T::Op(op)) = self.peek().cloned() {
                if op != b'+' && op != b'-' {
                    break;
                }
                self.at += 1;
                let y = self.product()?;
                if x.2 != y.2 && !(x.2 && x.0 == 0.0) && !(y.2 && y.0 == 0.0) {
                    return None;
                }
                let k = if op == b'-' { -1.0 } else { 1.0 };
                x = (x.0 + k * y.0, x.1 + k * y.1, x.2 && y.2);
            }
            Some(x)
        }
    }
    let mut p = P { t: &toks, at: 0, em, panel, depth: 0 };
    let x = p.total()?;
    if p.at != toks.len() || (x.2 && x.0 != 0.0) {
        return None;
    }
    Some((x.0, x.1))
}

/// env(name[, fallback]): the panel has no notch, title bar or inset of its own, so every one is
/// its fallback, else 0px.
pub fn resolve_env(v: &str) -> Option<String> {
    env_at(v, 0)
}

fn env_at(v: &str, depth: usize) -> Option<String> {
    if !v.contains("env(") {
        return Some(v.to_string());
    }
    if depth >= MAX_VAR_DEPTH {
        return None;
    }
    let mut out = String::new();
    let mut i = 0usize;
    loop {
        let j = match v[i..].find("env(") {
            Some(p) => i + p,
            None => {
                out.push_str(&v[i..]);
                break;
            }
        };
        if j > 0 && (v.as_bytes()[j - 1].is_ascii_alphanumeric() || v.as_bytes()[j - 1] == b'-' || v.as_bytes()[j - 1] == b'_') {
            out.push_str(&v[i..j + 4]);
            i = j + 4;
            continue;
        }
        out.push_str(&v[i..j]);
        let end = balanced(v, j + 3)?;
        let inner = &end[1..end.len() - 1];
        match inner.find(',') {
            Some(c) if !inner[c + 1..].trim().is_empty() => out.push_str(&env_at(inner[c + 1..].trim(), depth + 1)?),
            _ => out.push_str("0px"),
        }
        i = j + 3 + end.len();
    }
    Some(out)
}

/// A length as (CSS px, percent of the containing block): a plain length, a percentage, or a
/// calc() of them. None when it cannot be read.
fn lin_of(v: &str, em: f64, panel: &Panel) -> Option<(f64, f64)> {
    let v = v.trim().to_ascii_lowercase();
    if v.starts_with("calc(") && v.ends_with(')') {
        return calc_lin(&v[5..v.len() - 1], em, panel);
    }
    if let Some(p) = v.strip_suffix('%') {
        return p.trim().parse::<f64>().ok().map(|x| (0.0, x));
    }
    length(&v, em, 0.0, panel).map(|x| (x, 0.0))
}

/// A box length with a percentage inside calc(), min(), max() or clamp(), kept as written.
fn rel_len(v: &str, em: f64, panel: &Panel) -> Option<BoxLen> {
    for (k, f) in ["min", "max", "clamp"].iter().enumerate() {
        if v.starts_with(&format!("{}(", f)) && v.ends_with(')') {
            let inner = &v[f.len() + 1..v.len() - 1];
            let parts = split_top(inner, ',');
            if parts.is_empty() || parts.len() > 3 || (*f == "clamp" && parts.len() != 3) {
                return None;
            }
            let mut args = [(0.0f64, 0.0f64); 3];
            for (i, part) in parts.iter().enumerate() {
                args[i] = lin_of(part, em, panel)?;
            }
            return Some(BoxLen::Pick(k as u8, args, parts.len() as u8));
        }
    }
    lin_of(v, em, panel).map(|(a, p)| BoxLen::Lin(a, p))
}

/// How far an opacity fades a box, of 255: 0 for none given, for 1 and above, and for 0 (which
/// is either a box that shows nothing, `invisible_style`, or one an animation brings in).
pub fn fade_of(opacity: Option<&str>) -> u8 {
    let op = match opacity {
        Some(o) => o.trim().to_ascii_lowercase(),
        None => return 0,
    };
    let n = match op.strip_suffix('%') {
        Some(p) => p.trim().parse::<f64>().ok().map(|v| v / 100.0),
        None => op.parse::<f64>().ok(),
    };
    match n {
        Some(v) if v.is_finite() && v > 0.0 && v < 1.0 => {
            let a = round_half_even(v * 255.0).clamp(0, 255);
            (255 - a) as u8
        }
        _ => 0,
    }
}

/// True when the declared style shows nothing: opacity 0 with no animation that could bring the
/// box back, or a transform that scales it to nothing.
fn invisible_style(opacity: Option<&str>, animation: &str, transform: &str) -> bool {
    if let Some(op) = opacity {
        let op = op.trim().to_ascii_lowercase();
        let n = if op.ends_with('%') { op[..op.len() - 1].parse::<f64>().ok() } else { op.parse::<f64>().ok() };
        let an = animation.trim().to_ascii_lowercase();
        if n == Some(0.0) && (an.is_empty() || an == "none") {
            return true;
        }
    }
    let tr = transform.to_ascii_lowercase();
    let b = tr.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] != b'(' {
            i += 1;
            continue;
        }
        let mut s0 = i;
        while s0 > 0 && (b[s0 - 1].is_ascii_lowercase() || b[s0 - 1].is_ascii_digit()) {
            s0 -= 1;
        }
        let close = match tr[i + 1..].find(|c: char| c == ',' || c == ')') {
            Some(k) => i + 1 + k,
            None => break,
        };
        let name = &tr[s0..i];
        if name.ends_with("scale") || name.ends_with("scalex") || name.ends_with("scaley") || name.ends_with("scale3d") {
            let first = tr[i + 1..close].trim();
            let zero = first == "0" || (first.starts_with("0.") && first.len() > 2 && first[2..].bytes().all(|c| c == b'0'));
            if zero {
                return true;
            }
        }
        i = close + 1;
    }
    false
}

/// The move in a transform: (x, y) from translate(a[, b]), translate3d(a, b, c), translateX(a)
/// and translateY(b); a percentage is of the box's own size. Other functions are passed over.
/// One argument of a transform function: a length (a percentage of the box's own size), a plain
/// number, or an angle (radians).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TfArg {
    Len(BoxLen),
    Num(f64),
    Ang(f64),
}

/// One function of a transform (its name lower case) and its arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct TfOp {
    pub name: String,
    pub args: Vec<TfArg>,
}

/// A transform's functions as written (None when one cannot be read: the transform is then
/// left as it was, a move at most).
fn transform_ops(tr: &str, bl: &dyn Fn(&str) -> Option<BoxLen>) -> Option<Vec<TfOp>> {
    const NAMES: [&str; 21] = [
        "translate", "translatex", "translatey", "translatez", "translate3d", "scale", "scalex", "scaley", "scalez", "scale3d", "rotate", "rotatex", "rotatey",
        "rotatez", "rotate3d", "skew", "skewx", "skewy", "matrix", "matrix3d", "perspective",
    ];
    let mut out = Vec::new();
    let mut rest = tr.trim();
    while !rest.is_empty() {
        let open = rest.find('(')?;
        let name = rest[..open].trim().to_string();
        if !NAMES.contains(&name.as_str()) {
            return None;
        }
        let mut depth = 0;
        let mut close = None;
        for (i, ch) in rest[open..].char_indices() {
            if ch == '(' {
                depth += 1;
            } else if ch == ')' {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + i);
                    break;
                }
            }
        }
        let close = close?;
        let mut args = Vec::new();
        for a in split_top(&rest[open + 1..close], ',') {
            let a = a.trim();
            if a.is_empty() {
                return None;
            }
            args.push(tf_arg(a, bl)?);
        }
        out.push(TfOp { name, args });
        rest = rest[close + 1..].trim_start();
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// An angle (deg, grad, rad, turn) in radians, a plain number, or a length.
fn tf_arg(a: &str, bl: &dyn Fn(&str) -> Option<BoxLen>) -> Option<TfArg> {
    let num = |t: &str| t.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    for (unit, k) in [("deg", std::f64::consts::PI / 180.0), ("grad", std::f64::consts::PI / 200.0), ("rad", 1.0), ("turn", 2.0 * std::f64::consts::PI)] {
        if let Some(v) = a.strip_suffix(unit).and_then(num) {
            return Some(TfArg::Ang(v * k));
        }
    }
    if let Some(v) = num(a) {
        return Some(TfArg::Num(v));
    }
    bl(a).filter(|x| *x != BoxLen::Auto).map(TfArg::Len)
}

/// The transform only moves the box in its plane (translate, translateX, translateY, a
/// translate3d with no depth): done where the box is placed, as before.
fn moves_only(ops: &[TfOp]) -> bool {
    let zero = |a: Option<&TfArg>| matches!(a, None | Some(TfArg::Num(0.0)) | Some(TfArg::Len(BoxLen::Px(0.0))));
    ops.iter().all(|o| matches!(o.name.as_str(), "translate" | "translatex" | "translatey") || (o.name == "translate3d" && zero(o.args.get(2))))
}

/// transform-origin or perspective-origin: across and down (a length, a percentage of the box's
/// own size, or left/center/right and top/center/bottom in either order) and, for a transform,
/// a depth in CSS px. Unsaid parts are its centre.
fn origin_of(v: &str, bl: &dyn Fn(&str) -> Option<BoxLen>, depth: bool) -> Option<(BoxLen, BoxLen, f64)> {
    let w = words(&v.trim().to_ascii_lowercase());
    if w.is_empty() || w.len() > 3 {
        return None;
    }
    let mut x: Option<BoxLen> = None;
    let mut y: Option<BoxLen> = None;
    let mut z = 0.0;
    let mut loose: Vec<BoxLen> = Vec::new();
    for (i, t) in w.iter().enumerate() {
        match t.as_str() {
            "left" => x = Some(BoxLen::Pct(0.0)),
            "right" => x = Some(BoxLen::Pct(100.0)),
            "top" => y = Some(BoxLen::Pct(0.0)),
            "bottom" => y = Some(BoxLen::Pct(100.0)),
            "center" => loose.push(BoxLen::Pct(50.0)),
            _ if i == 2 => {
                if !depth {
                    return None;
                }
                match bl(t)? {
                    BoxLen::Px(p) => z = p,
                    _ => return None,
                }
            }
            _ => loose.push(bl(t).filter(|b| *b != BoxLen::Auto)?),
        }
    }
    // what is said without a side's name: across first, then down
    for l in loose {
        if x.is_none() {
            x = Some(l);
        } else if y.is_none() {
            y = Some(l);
        }
    }
    Some((x.unwrap_or(BoxLen::Pct(50.0)), y.unwrap_or(BoxLen::Pct(50.0)), z))
}

fn translate_of(tr: &str, bl: &dyn Fn(&str) -> Option<BoxLen>) -> (Option<BoxLen>, Option<BoxLen>) {
    let mut tx: Option<BoxLen> = None;
    let mut ty: Option<BoxLen> = None;
    let b = tr.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] != b'(' {
            i += 1;
            continue;
        }
        let mut s = i;
        while s > 0 && (b[s - 1].is_ascii_lowercase() || b[s - 1].is_ascii_digit()) {
            s -= 1;
        }
        let close = match tr[i + 1..].find(')') {
            Some(k) => i + 1 + k,
            None => break,
        };
        let name = &tr[s..i];
        let parts: Vec<&str> = tr[i + 1..close].split(',').map(|p| p.trim()).collect();
        let at = |k: usize| -> Option<BoxLen> {
            match parts.get(k) {
                Some(p) if !p.is_empty() => bl(*p).filter(|x| *x != BoxLen::Auto),
                _ => None,
            }
        };
        match name {
            "translate" | "translate3d" => {
                if let Some(a) = at(0) {
                    tx = Some(a);
                }
                if let Some(a) = at(1) {
                    ty = Some(a);
                }
            }
            "translatex" => {
                if let Some(a) = at(0) {
                    tx = Some(a);
                }
            }
            "translatey" => {
                if let Some(a) = at(0) {
                    ty = Some(a);
                }
            }
            _ => {}
        }
        i = close + 1;
    }
    (tx, ty)
}

pub fn root_style() -> Computed {
    Computed { font_size: ROOT_PX, font_weight: 400, bg_eff: (0, 0, 0, 1.0), flex_direction: "row".to_string(), flex_wrap: "nowrap".to_string(), ..Default::default() }
}

fn hls_to_rgb(h: f64, l: f64, s: f64) -> (f64, f64, f64) {
    // colorsys.hls_to_rgb
    if s == 0.0 {
        return (l, l, l);
    }
    let m2 = if l <= 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let m1 = 2.0 * l - m2;
    let v = |hue: f64| -> f64 {
        let hue = hue - hue.floor();
        if hue < 1.0 / 6.0 {
            m1 + (m2 - m1) * hue * 6.0
        } else if hue < 0.5 {
            m2
        } else if hue < 2.0 / 3.0 {
            m1 + (m2 - m1) * (2.0 / 3.0 - hue) * 6.0
        } else {
            m1
        }
    };
    (v(h + 1.0 / 3.0), v(h), v(h - 1.0 / 3.0))
}

fn round_half_even(x: f64) -> i32 {
    // Python's round(): half to even
    let f = x.floor();
    let d = x - f;
    if d > 0.5 {
        f as i32 + 1
    } else if d < 0.5 {
        f as i32
    } else if (f as i64) % 2 == 0 {
        f as i32
    } else {
        f as i32 + 1
    }
}

/// (r, g, b, a 0..1) or None (the server's parse_color).
pub fn parse_color(v: &str) -> Option<Rgba> {
    let v = v.trim().to_ascii_lowercase();
    if v.is_empty() {
        return None;
    }
    if v == "transparent" {
        return Some((0, 0, 0, 0.0));
    }
    if let Some((_, r, g, b)) = NAMED_COLORS.iter().find(|(n, _, _, _)| *n == v) {
        return Some((*r, *g, *b, 1.0));
    }
    if let Some(h) = v.strip_prefix('#') {
        if !(3..=8).contains(&h.len()) || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let h: String = if h.len() == 3 || h.len() == 4 { h.chars().flat_map(|c| [c, c]).collect() } else { h.to_string() };
        if h.len() != 6 && h.len() != 8 {
            return None;
        }
        let p = |i: usize| i32::from_str_radix(&h[i..i + 2], 16).unwrap_or(0);
        let a = if h.len() == 8 { p(6) as f64 / 255.0 } else { 1.0 };
        return Some((p(0), p(2), p(4), a));
    }
    let (kind, inner) = if let Some(i) = v.strip_prefix("rgba(").or_else(|| v.strip_prefix("rgb(")) {
        ("rgb", i)
    } else if let Some(i) = v.strip_prefix("hsla(").or_else(|| v.strip_prefix("hsl(")) {
        ("hsl", i)
    } else {
        return None;
    };
    let inner = inner.strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(|c: char| c.is_whitespace() || c == ',' || c == '/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 3 {
        return None;
    }
    let num = |x: &str, scale: f64| -> Option<f64> {
        if let Some(p) = x.strip_suffix('%') {
            Some(p.parse::<f64>().ok()? * scale / 100.0)
        } else {
            x.parse::<f64>().ok()
        }
    };
    let mut a = 1.0;
    if parts.len() >= 4 {
        a = if parts[3].ends_with('%') { num(parts[3], 1.0)? } else { parts[3].parse::<f64>().ok()? };
    }
    let (r, g, b) = if kind == "rgb" {
        let c = |x: &str| -> Option<i32> { Some(round_half_even(num(x, 255.0)?).max(0).min(255)) };
        (c(parts[0])?, c(parts[1])?, c(parts[2])?)
    } else {
        let hh = (parts[0].replace("deg", "").parse::<f64>().ok()?.rem_euclid(360.0)) / 360.0;
        let ss = if parts[1].ends_with('%') { num(parts[1], 1.0)? } else { parts[1].parse::<f64>().ok()? };
        let ll = if parts[2].ends_with('%') { num(parts[2], 1.0)? } else { parts[2].parse::<f64>().ok()? };
        let (rr, gg, bb) = hls_to_rgb(hh, ll, ss);
        (round_half_even(rr * 255.0), round_half_even(gg * 255.0), round_half_even(bb * 255.0))
    };
    Some((r, g, b, a.max(0.0).min(1.0)))
}

/// The first colour in a background or border value.
/// The address in a value's first url(...) (quoted or not; a data: address whole).
pub fn css_url(v: &str) -> Option<String> {
    let i = v.to_ascii_lowercase().find("url(")?;
    let rest = v[i + 4..].trim_start();
    let u = if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let body = &rest[1..];
        &body[..body.find(q)?]
    } else {
        rest[..rest.find(')')?].trim()
    };
    if u.is_empty() || u.len() > 2 * 1024 * 1024 {
        None
    } else {
        Some(u.to_string())
    }
}

/// How a picture fits its box by the words of a size and position (outside any url()): its fit
/// (Some(1) contain, Some(2) cover, Some(0) a size of its own) and whether it is in the middle.
fn fit_words(v: &str) -> (Option<u8>, bool) {
    let low = v.to_ascii_lowercase();
    // what is inside url(...) is not a word of the value
    let mut plain = String::new();
    let mut rest = low.as_str();
    while let Some(i) = rest.find("url(") {
        plain.push_str(&rest[..i]);
        let after = &rest[i + 4..];
        let end = match after.trim_start().chars().next() {
            Some(q) if q == '"' || q == '\'' => {
                let lead = after.len() - after.trim_start().len();
                after[lead + 1..].find(q).map(|e| lead + 1 + e + 1).and_then(|e| after[e..].find(')').map(|c| e + c + 1)).unwrap_or(after.len())
            }
            _ => after.find(')').map(|c| c + 1).unwrap_or(after.len()),
        };
        rest = &after[end..];
    }
    plain.push_str(rest);
    let words: Vec<&str> = plain.split(|c: char| c.is_whitespace() || c == '/' || c == ',').filter(|w| !w.is_empty()).collect();
    let fit = if words.contains(&"contain") {
        Some(1)
    } else if words.contains(&"cover") {
        Some(2)
    } else if words.iter().any(|w| w.ends_with("px") || w.ends_with('%') || *w == "auto") {
        Some(0)
    } else {
        None
    };
    (fit, words.contains(&"center") || words.contains(&"50%"))
}

pub fn first_color(v: &str) -> Option<Rgba> {
    // #hex | rgb()/hsl()(...) | words
    let b = v.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'#' {
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_hexdigit() {
                j += 1;
            }
            let n = j - i - 1;
            let boundary = j >= b.len() || !(b[j].is_ascii_alphanumeric() || b[j] == b'_');
            if (3..=8).contains(&n) && boundary {
                if let Some(c) = parse_color(&v[i..j]) {
                    return Some(c);
                }
            }
            i = j.max(i + 1);
        } else if c.is_ascii_alphabetic() {
            let mut j = i;
            while j < b.len() && b[j].is_ascii_alphabetic() {
                j += 1;
            }
            let word = &v[i..j];
            let lw = word.to_ascii_lowercase();
            if (lw == "rgb" || lw == "rgba" || lw == "hsl" || lw == "hsla") && j < b.len() && b[j] == b'(' {
                if let Some(p) = v[j..].find(')') {
                    if let Some(c) = parse_color(&v[i..j + p + 1]) {
                        return Some(c);
                    }
                    i = j + p + 1;
                    continue;
                }
            }
            let boundary_before = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
            let boundary_after = j >= b.len() || !(b[j].is_ascii_alphanumeric() || b[j] == b'_');
            if boundary_before && boundary_after {
                if let Some(c) = parse_color(word) {
                    return Some(c);
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    None
}

/// c (with alpha) over an opaque colour.
pub fn over(c: Rgba, under: Rgba) -> Rgba {
    let a = c.3;
    let m = |x: i32, u: i32| round_half_even(x as f64 * a + u as f64 * (1.0 - a));
    (m(c.0, under.0), m(c.1, under.1), m(c.2, under.2), 1.0)
}

/// linear-gradient(...) -> (first colour, last colour, "v" or "h"), or None.
pub fn gradient(v: &str) -> Option<(Rgba, Rgba, String)> {
    let low = v.to_ascii_lowercase();
    let p = low.find("linear-gradient(")?;
    let start = p + "linear-gradient(".len();
    let end = v.rfind(')')?;
    if end <= start {
        return None;
    }
    let mut args = split_top(&v[start..end], ',');
    if args.len() < 2 {
        return None;
    }
    let (mut d, mut rev) = ("v", false);
    let first = args[0].trim().to_ascii_lowercase();
    let is_angle = {
        let t = first.trim_end_matches("deg").trim_end_matches("turn").trim_end_matches("rad");
        t.len() < first.len() && !t.is_empty() && t.parse::<f64>().is_ok()
    };
    if first.starts_with("to ") || is_angle {
        args.remove(0);
        if let Some(dir) = first.strip_prefix("to ") {
            let words: Vec<&str> = dir.split_whitespace().collect();
            if words == ["top"] {
                rev = true;
            } else if words == ["right"] {
                d = "h";
            } else if words == ["left"] {
                d = "h";
                rev = true;
            }
        } else {
            let (num, unit) = if let Some(t) = first.strip_suffix("deg") {
                (t, 1.0)
            } else if let Some(t) = first.strip_suffix("turn") {
                (t, 360.0)
            } else {
                (first.trim_end_matches("rad"), 57.29578)
            };
            let ang = (num.parse::<f64>().unwrap_or(0.0) * unit).rem_euclid(360.0);
            if (45.0..135.0).contains(&ang) {
                d = "h";
            } else if (225.0..315.0).contains(&ang) {
                d = "h";
                rev = true;
            } else if !(45.0..315.0).contains(&ang) {
                rev = true;
            }
        }
    }
    let mut cols: Vec<Rgba> = Vec::new();
    for a in args.iter() {
        let a = a.trim();
        let tok = if a.starts_with("rgb") || a.starts_with("hsl") {
            match a.rfind(')') {
                Some(q) => format!("{})", &a[..q]),
                None => a.to_string(),
            }
        } else {
            a.split(' ').next().unwrap_or("").to_string()
        };
        if let Some(c) = first_color(&tok) {
            cols.push(c);
        }
    }
    if cols.len() < 2 {
        return None;
    }
    let (c1, c2) = if rev { (cols[cols.len() - 1], cols[0]) } else { (cols[0], cols[cols.len() - 1]) };
    Some((c1, c2, d.to_string()))
}

fn balanced(text: &str, start: usize) -> Option<String> {
    // text[start] == '(' : the text up to its matching ')', quotes respected
    let b = text.as_bytes();
    let (mut depth, mut i, mut q): (i32, usize, u8) = (0, start, 0);
    while i < b.len() {
        let ch = b[i];
        if q != 0 {
            if ch == b'\\' {
                i += 1;
            } else if ch == q {
                q = 0;
            }
        } else if ch == b'\'' || ch == b'"' || ch == b'`' {
            q = ch;
        } else if ch == b'(' {
            depth += 1;
        } else if ch == b')' {
            depth -= 1;
            if depth == 0 {
                return Some(text[start..=i].to_string());
            }
        }
        i += 1;
    }
    None
}

/// var(--name, fallback) resolved against the custom properties in scope.
pub fn resolve_var(v: &str, vars: &[(String, String)], depth: usize) -> Option<String> {
    if !v.contains("var(") {
        return Some(v.to_string());
    }
    if depth >= MAX_VAR_DEPTH {
        return None;
    }
    let mut out = String::new();
    let mut i = 0usize;
    loop {
        let j = match v[i..].find("var(") {
            Some(p) => i + p,
            None => {
                out.push_str(&v[i..]);
                break;
            }
        };
        out.push_str(&v[i..j]);
        let end = balanced(v, j + 3)?;
        let inner = &end[1..end.len() - 1];
        let (name, fb) = match inner.find(',') {
            Some(c) => (&inner[..c], Some(&inner[c + 1..])),
            None => (inner, None),
        };
        let rep: Option<String> = vars.iter().find(|(k, _)| k == name.trim()).map(|(_, val)| val.clone()).or_else(|| fb.map(|f| f.trim().to_string()));
        let rep = resolve_var(&rep?, vars, depth + 1)?;
        if out.len() + rep.len() > MAX_VAR_LEN {
            return None;
        }
        out.push_str(&rep);
        i = j + 3 + end.len();
    }
    Some(out)
}

fn font_keyword(v: &str) -> Option<Option<f64>> {
    match v {
        "xx-small" => Some(Some(9.0)),
        "x-small" => Some(Some(10.0)),
        "small" => Some(Some(13.0)),
        "medium" => Some(Some(16.0)),
        "large" => Some(Some(18.0)),
        "x-large" => Some(Some(24.0)),
        "xx-large" => Some(Some(32.0)),
        "smaller" | "larger" => Some(None),
        _ => None,
    }
}

fn first_px(v: &str) -> Option<f64> {
    // (\d+(?:\.\d+)?)px
    let b = v.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let s = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            if v[i..].starts_with("px") {
                if let Ok(x) = v[s..i].parse::<f64>() {
                    return Some(x);
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

fn font_shorthand_size(v: &str) -> Option<String> {
    // (\d+(?:\.\d+)?(?:px|rem|em|%|pt))
    let b = v.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() || (b[i] == b'.' && i + 1 < b.len() && b[i + 1].is_ascii_digit()) { // a size may start with a dot (.62rem)
            let s = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            for u in ["px", "rem", "em", "%", "pt"] {
                if v[i..].starts_with(u) {
                    return Some(format!("{}{}", &v[s..i], u));
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

const LIST_TYPES: &[&str] = &["none", "disc", "circle", "square", "decimal", "decimal-leading-zero", "lower-alpha", "upper-alpha", "lower-latin", "upper-latin", "lower-roman", "upper-roman"];

const FAMILY_MONO: &[&str] = &["monospace", "ui-monospace", "jetbrains mono", "menlo", "consolas", "courier", "courier new", "sf mono", "sfmono-regular", "cascadia code", "cascadia mono", "fira code", "fira mono", "source code pro", "dejavu sans mono", "liberation mono", "monaco", "roboto mono", "ibm plex mono", "ubuntu mono", "lucida console", "andale mono", "noto sans mono", "hack", "inconsolata"];
const FAMILY_SERIF: &[&str] = &["serif", "ui-serif", "georgia", "times", "times new roman", "iowan old style", "palatino", "palatino linotype", "garamond", "cambria", "dejavu serif", "liberation serif", "noto serif", "book antiqua", "baskerville", "charter", "constantia"];
const FAMILY_SANS: &[&str] = &["sans-serif", "ui-sans-serif", "system-ui", "-apple-system", "blinkmacsystemfont", "segoe ui", "roboto", "helvetica", "helvetica neue", "arial", "inter", "space grotesk", "work sans", "dejavu sans", "liberation sans", "noto sans", "verdana", "tahoma", "ubuntu", "cantarell", "open sans", "lato", "source sans pro"];

/// A font-family list as the engine's faces: 1 mono, 2 serif, 0 sans (the first name it knows
/// decides; none known: sans).
pub fn family_of(v: &str) -> u8 {
    for name in split_top(v, ',') {
        let n = name.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_ascii_lowercase();
        if FAMILY_MONO.contains(&n.as_str()) {
            return 1;
        }
        if FAMILY_SERIF.contains(&n.as_str()) {
            return 2;
        }
        if FAMILY_SANS.contains(&n.as_str()) {
            return 0;
        }
    }
    0
}

/// The font shorthand's family: what follows its size (and line height).
fn font_shorthand_family(f: &str) -> Option<String> {
    let b = f.as_bytes();
    let mut i = 0;
    while i < b.len() {
        // a size: digits (and a point), then px, rem, em, % or pt
        if b[i].is_ascii_digit() || (b[i] == b'.' && i + 1 < b.len() && b[i + 1].is_ascii_digit()) {
            let s0 = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            let rest = &f[i..];
            let unit = ["px", "rem", "em", "%", "pt"].iter().find(|u| rest.starts_with(*u)).copied();
            if let Some(u) = unit {
                let _ = s0;
                let mut j = i + u.len();
                let after = &f[j..];
                let trimmed = after.trim_start();
                if trimmed.starts_with('/') {
                    // the line height: up to the next white space
                    let k = after.len() - trimmed.len();
                    j += k + 1;
                    let lh = f[j..].trim_start();
                    j += f[j..].len() - lh.len();
                    while j < b.len() && !b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                }
                let fam = f[j..].trim();
                return if fam.is_empty() || !f[j..].starts_with(|c: char| c.is_whitespace()) { None } else { Some(fam.to_string()) };
            }
            continue;
        }
        i += 1;
    }
    None
}

/// The font shorthand's line height: what follows the slash after its size.
fn font_shorthand_lh(f: &str) -> Option<String> {
    let low = f.to_ascii_lowercase();
    let b = low.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() || (b[i] == b'.' && i + 1 < b.len() && b[i + 1].is_ascii_digit()) {
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            let rest = &low[i..];
            if let Some(u) = ["px", "rem", "em", "%", "pt"].iter().find(|u| rest.starts_with(*u)) {
                let after = rest[u.len()..].trim_start();
                if let Some(lh) = after.strip_prefix('/') {
                    let lh = lh.trim_start();
                    let end = lh.find(char::is_whitespace).unwrap_or(lh.len());
                    if end > 0 {
                        return Some(lh[..end].to_string());
                    }
                }
                return None;
            }
            continue;
        }
        i += 1;
    }
    None
}

/// The lines a text-decoration value draws: 1 underline, 2 line-through, 4 overline.
fn deco_bits(ws: &[String]) -> u8 {
    let mut bits = 0u8;
    for w in ws {
        match w.as_str() {
            "underline" => bits |= 1,
            "line-through" => bits |= 2,
            "overline" => bits |= 4,
            _ => {}
        }
    }
    bits
}

fn word_bold(v: &str) -> bool {
    // \bbold\b | \b[6-9]00\b
    v.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "bold" || (w.len() == 3 && w.ends_with("00") && ('6'..='9').contains(&w.chars().next().unwrap_or('0'))))
}

impl Styler {
    /// The computed style of one element given its parent's (the server's _compute).
    pub fn compute(&self, dom: &Dom, i: usize, parent: &Computed, panel: &Panel) -> Computed {
        let (decl, pes) = self.declared_all(dom, i);
        let ua = self.last_ua.borrow().clone();
        let node = &dom.nodes[i];
        let mut st = self.compute_from(decl, ua, &node.tag, &node.attrs, parent, panel);
        // the boxes its ::before and ::after generate: styled as children of the element, there
        // when their content says something (an empty string too: a box drawn by its style)
        let own = st.clone();
        for (k, pd) in pes.into_iter().enumerate() {
            let Some(pd) = pd else { continue };
            let mut ps = self.compute_from(pd, Vec::new(), "::pseudo", &[], &own, panel);
            let Some(text) = ps.content.as_deref().and_then(|c| generated(c, &node.attrs)) else { continue };
            if ps.display.as_deref() == Some("none") {
                continue;
            }
            ps.gen = Some(text);
            if k == 0 {
                st.before = Some(Box::new(ps));
            } else {
                st.after = Some(Box::new(ps));
            }
        }
        st
    }

    /// The computed style from declared values (the element's tag and attributes say which
    /// are form controls), given the parent's.
    fn compute_from(&self, decl: Vec<(String, String, bool)>, ua: Vec<String>, tag: &str, attrs: &[(String, String)], parent: &Computed, panel: &Panel) -> Computed {
        let mut st = Computed { vars: parent.vars.clone(), fs_set: parent.fs_set, bg_eff: parent.bg_eff, font_size: parent.font_size, font_weight: parent.font_weight, text_transform: parent.text_transform.clone(), text_align: parent.text_align.clone(), visibility: parent.visibility.clone(), color: parent.color, inert: parent.inert, nowrap: parent.nowrap, ws: parent.ws, wrap_any: parent.wrap_any, collapse: parent.collapse, spacing: parent.spacing, caption_bottom: parent.caption_bottom, ff: parent.ff, italic: parent.italic, ls: parent.ls, tsh: parent.tsh.clone(), deco: parent.deco, deco_c: parent.deco_c, line_height: parent.line_height, lh_f: parent.lh_f, lst: parent.lst.clone(), accent: parent.accent, dark: parent.dark, flex_direction: String::new(), flex_wrap: String::new(), ..Default::default() };
        let _ = INHERITED;
        for (name, v, _) in decl.iter() {
            if name.starts_with("--") {
                let vars = std::sync::Arc::make_mut(&mut st.vars);
                match vars.iter_mut().find(|(k, _)| k == name) {
                    Some(slot) => slot.1 = v.clone(),
                    None => vars.push((name.clone(), v.clone())),
                }
            }
        }
        let mut val: Vec<(String, Option<String>)> = decl.iter().filter(|(n, _, _)| !n.starts_with("--")).map(|(n, v, _)| (n.clone(), resolve_var(v, &st.vars, 0).and_then(|r| resolve_env(&r)))).collect();
        // a border whose var() names a property never set (and gives no fallback) is invalid
        // where it is computed: unset, so none, as a browser takes it (not the browser's own
        // border of a field, which it overrides: Comms' fields drew one Chrome does not)
        for (n, v) in val.iter_mut() {
            if v.is_none() && matches!(n.as_str(), "border" | "border-top" | "border-right" | "border-bottom" | "border-left") {
                *v = Some("none".to_string());
            }
        }
        let get = |val: &Vec<(String, Option<String>)>, k: &str| -> Option<String> { val.iter().find(|(n, _)| n == k).and_then(|(_, v)| v.clone()).filter(|s| !s.is_empty()) };
        // what a pseudo-element generates (an element's own content is its children)
        st.content = get(&val, "content");
        for k in SVG_PAINT.iter() {
            if let Some(v) = get(&val, *k) {
                st.svg.push((k.to_string(), v));
            }
        }
        for k in ["background-color", "background"] {
            let said = get(&val, k).unwrap_or_default().trim().to_ascii_lowercase();
            if ["none", "transparent", "none transparent", "transparent none", "0 0", "rgba(0,0,0,0)", "rgba(0, 0, 0, 0)"].contains(&said.as_str()) {
                st.bg_none = true;
            }
        }
        if val.iter().any(|(n, _)| n == "font") && !val.iter().any(|(n, _)| n == "font-size") {
            let f = get(&val, "font").unwrap_or_default();
            if let Some(sz) = font_shorthand_size(&f) {
                val.push(("font-size".to_string(), Some(sz)));
            }
            if word_bold(&f) && !val.iter().any(|(n, _)| n == "font-weight") {
                val.push(("font-weight".to_string(), Some("700".to_string())));
            }
        }
        if let Some(f) = get(&val, "font") {
            // the shorthand's family (after its size and line height) and its style (the page's
            // shorthand wins over the browser's own longhand: code's monospace, em's italic; and
            // it sets the style either way)
            let ua_has = |k: &str| ua.iter().any(|p| p == k);
            let wins = !ua_has("font");
            let said = |val: &Vec<(String, Option<String>)>, k: &str| val.iter().any(|(n, _)| n == k);
            if f.trim().eq_ignore_ascii_case("inherit") && wins {
                // font: inherit: the whole font is the parent's (a button set in the page's own
                // type, not the browser's control font); what the browser's own sheet says of
                // its parts gives way
                for k in ["font-family", "font-weight", "font-style", "font-size", "line-height"] {
                    if ua_has(k) {
                        val.retain(|(n, _)| n != k);
                    }
                }
            }
            if let Some(fam) = font_shorthand_family(f.trim()) {
                if !said(&val, "font-family") || (ua_has("font-family") && wins) {
                    val.retain(|(n, _)| n != "font-family");
                    val.push(("font-family".to_string(), Some(fam)));
                }
            }
            let low = f.to_ascii_lowercase();
            // (font: inherit says nothing of the style: it is the parent's, as the rest is)
            if !f.trim().eq_ignore_ascii_case("inherit") && (!said(&val, "font-style") || (ua_has("font-style") && wins)) {
                let it = low.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "italic" || w == "oblique");
                val.retain(|(n, _)| n != "font-style");
                val.push(("font-style".to_string(), Some(if it { "italic" } else { "normal" }.to_string())));
            }
            if !val.iter().any(|(n, _)| n == "line-height") {
                if let Some(lh) = font_shorthand_lh(&f) {
                    val.push(("line-height".to_string(), Some(lh)));
                } else if font_shorthand_size(&f).is_some() {
                    // the shorthand sets every part of the font: with no line height of its
                    // own the line height is the font's again, not the one handed down (a
                    // button set in font: 12px sans-serif on a page of line-height 1.5)
                    val.push(("line-height".to_string(), Some("normal".to_string())));
                }
            }
        }
        let pfs = parent.font_size;
        if let Some(fv) = get(&val, "font-size") {
            let fv = fv.trim().to_ascii_lowercase();
            let mut px = match font_keyword(&fv) {
                Some(k) => k,
                None => length(&fv, pfs, pfs, panel),
            };
            if fv == "smaller" {
                px = Some(pfs / 1.2);
            } else if fv == "larger" {
                px = Some(pfs * 1.2);
            }
            if let Some(p) = px {
                if p != 0.0 && (6.0..=200.0).contains(&p) {
                    st.font_size = p;
                    if !ua.contains(&"font-size".to_string()) {
                        st.fs_set = true;
                    }
                }
            }
        }
        let ctl = matches!(tag, "button" | "input" | "select" | "textarea");
        let font_inherit = get(&val, "font").map(|f| f.trim().eq_ignore_ascii_case("inherit")).unwrap_or(false);
        if ctl && !font_inherit && !val.iter().any(|(n, _)| n == "font-size") {
            // a form control's text is the browser's own size (font: -webkit-small-control), not
            // its parent's: what its em lengths are of, and what is handed down inside it
            st.font_size = CONTROL_PX;
        }
        if let Some(w) = get(&val, "font-weight") {
            let w = w.trim().to_ascii_lowercase();
            st.font_weight = match w.as_str() {
                "bold" | "bolder" => 700,
                "normal" => 400,
                "lighter" => 300,
                _ => {
                    if !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit()) {
                        w.parse().unwrap_or(st.font_weight)
                    } else {
                        st.font_weight
                    }
                }
            };
        }
        if let Some(t) = get(&val, "text-transform") {
            match t.trim().to_ascii_lowercase().as_str() {
                "inherit" | "unset" => {}
                "initial" | "none" => st.text_transform = None,
                t => st.text_transform = Some(t.to_string()),
            }
        }
        if let Some(t) = get(&val, "text-align") {
            match t.trim().to_ascii_lowercase().as_str() {
                "inherit" | "unset" => {}
                "initial" => st.text_align = None,
                t => st.text_align = Some(t.to_string()),
            }
        }
        if let Some(t) = get(&val, "visibility") {
            st.visibility = Some(t.trim().to_ascii_lowercase());
        }
        if let Some(cv) = get(&val, "color") {
            let cv = cv.trim().to_ascii_lowercase();
            let c = if cv == "inherit" || cv == "currentcolor" { parent.color } else { parse_color(&cv) };
            if let Some(c) = c {
                st.color = Some(c);
            }
        }
        if let Some(c) = st.color {
            for (n, v) in val.iter_mut() {
                if n.starts_with("border") || n.starts_with("background") || n.starts_with("outline") || n == "box-shadow" || n == "text-shadow" {
                    if let Some(w) = v.as_deref().and_then(|s| with_current(s, c)) {
                        *v = Some(w);
                    }
                }
            }
        }
        // color-scheme: dark where the page offers dark, the panel preferring dark as HOM3's own
        // pages are (light dark, dark light, only dark); html's from the page's <meta
        // name="color-scheme"> where no rule says. html's dark: the page's text white (the
        // browser's dark canvas text) unless the page colours it
        let cs = get(&val, "color-scheme").or_else(|| if tag == "html" { self.meta_scheme.borrow().clone() } else { None });
        if let Some(cs) = cs {
            let ws = words(&cs.to_ascii_lowercase());
            st.dark = match ws.first().map(|w| w.as_str()) {
                Some("inherit") | Some("unset") => parent.dark,
                _ => ws.iter().any(|w| w == "dark"),
            };
        }
        if tag == "html" && st.dark && get(&val, "color").is_none() {
            st.color = Some((255, 255, 255, 1.0));
        }
        // accent-color: auto is the browser's own (none here); currentColor is the text's
        if let Some(av) = get(&val, "accent-color") {
            let av = av.trim().to_ascii_lowercase();
            st.accent = match av.as_str() {
                "auto" | "initial" => None,
                "inherit" | "unset" => parent.accent,
                "currentcolor" => st.color,
                _ => parse_color(&av).or(st.accent),
            };
        }
        // text: the font family, italic, letter-spacing, the lines drawn with it and their colour
        if let Some(fv) = get(&val, "font-family") {
            let fv = fv.trim().to_ascii_lowercase();
            if fv != "inherit" {
                st.ff = family_of(&fv);
            }
        }
        // the lengths after this in "ch" are of this element's face
        CH_EM.with(|c| c.set(CH_OF[(st.ff as usize).min(2)]));
        if let Some(fsv) = get(&val, "font-style") {
            let fsv = fsv.trim().to_ascii_lowercase();
            if fsv == "italic" || fsv.starts_with("oblique") {
                st.italic = true;
            } else if fsv == "normal" {
                st.italic = false;
            }
        }
        if let Some(tv) = get(&val, "text-shadow") {
            if tv.trim() != "inherit" {
                st.tsh = text_shadows_of(&tv, st.font_size, panel);
            }
        }
        if let Some(lv) = get(&val, "letter-spacing") {
            let lv = lv.trim().to_ascii_lowercase();
            if lv == "normal" {
                st.ls = None;
            } else if lv != "inherit" {
                if let Some(lx) = length(&lv, st.font_size, st.font_size, panel) {
                    st.ls = Some(lx);
                }
            }
        }
        let dline = get(&val, "text-decoration-line").or_else(|| get(&val, "text-decoration"));
        if let Some(dl) = dline {
            let ws = words(&dl.to_ascii_lowercase());
            let bits = deco_bits(&ws);
            let mut dc = get(&val, "text-decoration-color").and_then(|c| parse_color(&c.trim().to_ascii_lowercase()));
            if dc.is_none() {
                if let Some(td) = get(&val, "text-decoration") {
                    for w in words(&td.to_ascii_lowercase()) {
                        if !["underline", "line-through", "overline", "none", "solid", "double", "dotted", "dashed", "wavy"].contains(&w.as_str()) {
                            dc = parse_color(&w).or(dc);
                        }
                    }
                }
            }
            if bits != 0 {
                st.deco |= bits;
                st.deco_c = dc.or(st.color);
            }
        }
        // its background layers (background-image's, else the shorthand's): their pictures, and
        // each layer's size, place and repeat (the shorthand's, then the longhands')
        {
            let short = get(&val, "background");
            let imgs = get(&val, "background-image").or_else(|| short.clone());
            let layers: Vec<String> = imgs.as_deref().map(|v| split_top(v, ',')).unwrap_or_default();
            st.bg_pics.clear();
            for (i, l) in layers.iter().enumerate() {
                if let Some(img) = layer_image(l) {
                    if img.to_ascii_lowercase().starts_with("url(") {
                        if let Some(u) = css_url(&img) {
                            st.bg_pics.push((i, u));
                        }
                    }
                }
            }
            // (a box whose colour alone is clipped to its content box: its one layer's too)
            let clipped = get(&val, "background-clip").is_some() || short.as_deref().map(|s| s.to_ascii_lowercase().contains("content-box")).unwrap_or(false);
            let n = if layers.is_empty() && clipped { 1 } else { layers.len() };
            let any = layers.iter().any(|l| layer_image(l).is_some()) || clipped;
            st.bg_geo = if any && n > 0 {
                let longs = ["background-size", "background-position", "background-repeat", "background-origin", "background-clip", "background-attachment"].map(|k| get(&val, k));
                bg_geos(n, short.as_deref(), [longs[0].as_deref(), longs[1].as_deref(), longs[2].as_deref(), longs[3].as_deref(), longs[4].as_deref(), longs[5].as_deref()], st.font_size, panel)
            } else {
                Vec::new()
            };
        }
        if let Some(v) = get(&val, "object-fit") {
            st.obj_fit = match v.trim().to_ascii_lowercase().as_str() {
                "contain" | "scale-down" => 1,
                "cover" => 2,
                "none" => 3,
                _ => 0,
            };
        }
        for name in ["-webkit-mask", "mask", "-webkit-mask-image", "mask-image"] {
            if let Some(v) = get(&val, name) {
                if let Some(u) = css_url(&v) {
                    st.mask_url = Some(u);
                } else if v.trim().eq_ignore_ascii_case("none") {
                    st.mask_url = None;
                }
                if name.ends_with("mask") {
                    let (f, m) = fit_words(&v);
                    st.mask_fit = f.unwrap_or(0);
                    st.mask_mid = m;
                }
            }
        }
        for name in ["-webkit-mask-size", "mask-size"] {
            if let Some(v) = get(&val, name) {
                st.mask_fit = fit_words(&v).0.unwrap_or(0);
            }
        }
        for name in ["-webkit-mask-position", "mask-position"] {
            if let Some(v) = get(&val, name) {
                st.mask_mid = fit_words(&v).1;
            }
        }
        let mut bg: Option<Rgba> = None;
        // the gradient layers (background-image's, else the shorthand's) and the colour under them
        let (mut grads, mut bgc): (Vec<Grad>, Option<Rgba>) = (Vec::new(), None);
        // the shorthand first: a longhand left beside it after the cascade was said after it
        // (bg_resets), and wins
        for name in ["background", "background-color", "background-image"] {
            if let Some(v) = get(&val, name) {
                match name {
                    "background-color" => bgc = first_color(&v),
                    "background" => {
                        grads = grads_of(&v, st.font_size, panel);
                        // the shorthand's colour is in its last layer (the one under the rest),
                        // among its other words (its picture's own colours are not it)
                        let last = split_top(&v, ',').pop().unwrap_or_default();
                        bgc = layer_color(&last);
                    }
                    _ => {}
                }
                if name == "background-image" {
                    if line_pattern(&v, st.font_size, panel).is_some() {
                        // lines tiled over the box (a grid): its layers drawn in their tiles, the
                        // box's colour still its own (not one gradient across it)
                        grads = grads_of(&v, st.font_size, panel);
                        continue;
                    }
                    grads = grads_of(&v, st.font_size, panel);
                    // one gradient across the box only when its top layer is a plain linear one
                    // (a repeating or radial layer, a texture, is not drawn)
                    let top = split_top(&v, ',').into_iter().next().unwrap_or_default();
                    if !top.trim().to_ascii_lowercase().starts_with("linear-gradient(") {
                        continue;
                    }
                    if let Some(g) = gradient(&top) {
                        st.grad = Some(g);
                        bg = None;
                    }
                    continue;
                }
                if let Some(g) = gradient(&v) {
                    st.grad = Some(g);
                    bg = None;
                    continue;
                }
                if let Some(c) = first_color(&v) {
                    if name != "background-image" {
                        bg = Some(c);
                        st.grad = None;
                    }
                }
            }
        }
        st.grads = grads;
        st.bgc = bgc.filter(|c| c.3 > 0.0);
        if let Some((c1, c2, d)) = st.grad.clone() {
            if c1.3 < 1.0 || c2.3 < 1.0 {
                // a gradient with a see-through end keeps one colour and how see-through it is
                // (its ends weighed by how solid each is)
                let wsum = c1.3 + c2.3;
                st.bga = Some(if wsum > 0.0 {
                    (
                        round_half_even((c1.0 as f64 * c1.3 + c2.0 as f64 * c2.3) / wsum),
                        round_half_even((c1.1 as f64 * c1.3 + c2.1 as f64 * c2.3) / wsum),
                        round_half_even((c1.2 as f64 * c1.3 + c2.2 as f64 * c2.3) / wsum),
                        wsum / 2.0,
                    )
                } else {
                    (0, 0, 0, 0.0)
                });
            }
            let c1 = if c1.3 < 1.0 { over(c1, parent.bg_eff) } else { c1 };
            let c2 = if c2.3 < 1.0 { over(c2, parent.bg_eff) } else { c2 };
            st.grad = Some((c1, c2, d));
            let mid = ((c1.0 + c2.0) / 2, (c1.1 + c2.1) / 2, (c1.2 + c2.2) / 2, 1.0);
            st.bg = Some(mid);
            st.bg_eff = mid;
        } else if let Some(b) = bg.filter(|b| b.3 > 0.0) {
            if b.3 < 1.0 {
                st.bga = Some(b); // the see-through colour as written, for a layer laid over the page
            }
            let c = if b.3 < 1.0 { over(b, parent.bg_eff) } else { b };
            st.bg = Some(c);
            st.bg_eff = c;
        } else {
            st.bg_eff = parent.bg_eff;
        }
        let (mut bw, mut bc): (Option<f64>, Option<Rgba>) = (None, None);
        if let Some(b) = get(&val, "border") {
            let b = b.trim().to_ascii_lowercase();
            if b == "none" || b == "0" || b == "0px" {
                bw = Some(0.0);
            } else {
                bw = Some(first_px(&b).unwrap_or(1.0));
                bc = first_color(&b);
            }
        }
        if let Some(b) = get(&val, "border-width") {
            bw = length(words(&b).first().map(|x| x.as_str()).unwrap_or(""), st.font_size, pfs, panel);
        }
        if let Some(b) = get(&val, "border-color") {
            bc = first_color(&b);
        }
        if let Some(b) = get(&val, "border-style") {
            let b = b.trim().to_ascii_lowercase();
            if b == "none" || b == "hidden" {
                bw = Some(0.0);
            }
        }
        if let (Some(w), Some(c)) = (bw, bc) {
            if w != 0.0 && c.3 > 0.0 {
                st.bd = Some(if c.3 < 1.0 { over(c, st.bg_eff) } else { c });
            }
        }
        // each side's colour (top, right, bottom, left): the border's, then border-color's one to
        // four, then a side's own (its shorthand, then its -color); none said: the text's colour
        let cur = st.color;
        let mut sc4: [Option<Rgba>; 4] = [None; 4];
        if let Some(b) = get(&val, "border") {
            let c0 = first_color(&b.trim().to_ascii_lowercase());
            sc4 = [c0.or(cur); 4];
        }
        if let Some(b) = get(&val, "border-color") {
            let cs: Vec<Option<Rgba>> = words(&b.to_ascii_lowercase()).iter().map(|w| parse_color(w)).collect();
            if !cs.is_empty() && cs.len() <= 4 && cs.iter().all(|c| c.is_some()) {
                let c: Vec<Rgba> = cs.into_iter().flatten().collect();
                let n = c.len();
                sc4 = [Some(c[0]), Some(c[1 % n]), Some(if n > 2 { c[2 % n] } else { c[0] }), Some(if n > 3 { c[3] } else { c[1 % n] })];
            }
        }
        for (i, side) in ["top", "right", "bottom", "left"].iter().enumerate() {
            if let Some(v) = get(&val, &format!("border-{}", side)) {
                sc4[i] = first_color(&v.trim().to_ascii_lowercase()).or(cur);
            }
            if let Some(v) = get(&val, &format!("border-{}-color", side)) {
                if let Some(c) = parse_color(&v.trim().to_ascii_lowercase()) {
                    sc4[i] = Some(c);
                }
            }
        }
        if sc4.iter().any(|c| c.is_some()) {
            let eff = st.bg_eff;
            st.bd4 = sc4.map(|c| c.filter(|c| c.3 > 0.0).map(|c| if c.3 < 1.0 { over(c, eff) } else { c }));
        }
        if let Some(r) = get(&val, "border-radius") {
            let w0 = words(&r);
            let first = w0.first().map(|x| x.as_str()).unwrap_or("").split('/').next().unwrap_or("");
            st.rp = 0;
            match first.strip_suffix('%').and_then(|n| n.trim().parse::<f64>().ok()) {
                // a percentage is of the box: half makes a circle of a square, a pill of a bar
                Some(pc) if pc.is_finite() => {
                    st.r = None;
                    st.rp = round_half_even(pc).clamp(0, 50) as u8;
                }
                _ => {
                    if let Some(x) = length(first, st.font_size, 0.0, panel) {
                        st.r = Some(round_half_even(x).max(0).min(64));
                    }
                }
            }
        }
        let disp = get(&val, "display").map(|d| d.trim().to_ascii_lowercase());
        let vis = get(&val, "visibility").map(|d| d.trim().to_ascii_lowercase());
        if disp.as_deref() == Some("none") || vis.as_deref() == Some("hidden") {
            st.hidden = true;
        }
        if let Some(p) = get(&val, "position") {
            let p = p.trim().to_ascii_lowercase();
            if p == "fixed" || p == "sticky" {
                st.fixed = true;
            }
        }
        if let Some(d) = disp {
            st.display = Some(d);
        }
        let flow = get(&val, "flex-flow").map(|f| f.to_ascii_lowercase()).unwrap_or_default();
        st.flex_direction = get(&val, "flex-direction").unwrap_or_else(|| if flow.contains("column") { "column".to_string() } else { "row".to_string() }).trim().to_ascii_lowercase();
        st.flex_wrap = get(&val, "flex-wrap").unwrap_or_else(|| if flow.contains("wrap") && !flow.contains("nowrap") { "wrap".to_string() } else { "nowrap".to_string() }).trim().to_ascii_lowercase();
        if let Some(o) = get(&val, "order") {
            if let Ok(x) = o.trim().parse::<i32>() {
                st.order = x;
            }
        }
        if let Some(t) = get(&val, "scroll-snap-type") {
            let t = t.to_ascii_lowercase();
            let w: Vec<&str> = t.split_whitespace().collect();
            if matches!(w.first().copied(), Some("x") | Some("both") | Some("inline")) {
                st.snap_x = if w.contains(&"mandatory") { 2 } else { 1 };
            }
        }
        if let Some(a) = get(&val, "scroll-snap-align") {
            // two values: down, then across; one value: both
            let a = a.to_ascii_lowercase();
            let w: Vec<&str> = a.split_whitespace().collect();
            st.snap_al = match w.get(1).or(w.first()).copied() {
                Some("start") => 1,
                Some("center") => 2,
                Some("end") => 3,
                _ => 0,
            };
        }
        let flex = get(&val, "flex").and_then(|f| flex_parts(&f));
        st.grow = flex.as_ref().map(|f| f.0).or(st.grow);
        if let Some(g) = get(&val, "flex-grow") {
            if let Some(first) = g.split_whitespace().next() {
                if let Ok(x) = first.parse::<f64>() {
                    st.grow = Some(x.max(0.0));
                }
            }
        }
        if let Some(g) = get(&val, "grid-template-columns") {
            st.grid = Some(g.trim().to_string());
        }
        if let Some(g) = get(&val, "grid-column") {
            st.grid_col = Some(g.trim().to_ascii_lowercase());
        }
        if let Some(g) = get(&val, "grid-template-rows") {
            st.grid_rows = Some(g.trim().to_ascii_lowercase());
        }
        if let Some(g) = get(&val, "grid-row").or_else(|| get(&val, "grid-row-start")) {
            st.grid_row = Some(g.trim().to_ascii_lowercase());
        }
        if let Some(g) = get(&val, "grid-column-start") {
            st.grid_col_start = Some(g.trim().to_ascii_lowercase());
        }
        if let Some(g) = get(&val, "grid-column-end") {
            st.grid_col_end = Some(g.trim().to_ascii_lowercase());
        }
        {
            let ox = get(&val, "overflow-x").map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
            let oa = get(&val, "overflow").map(|s| s.trim().split(' ').next().unwrap_or("").to_ascii_lowercase());
            if let Some(ov) = ox.or(oa) {
                if matches!(ov.as_str(), "auto" | "scroll" | "hidden" | "clip") {
                    st.ovx = Some(ov);
                }
            }
        }
        {
            // ... and down the page (overflow-y, or overflow's second value, or its only one)
            let ovs: Vec<String> = get(&val, "overflow").map(|s| s.trim().to_ascii_lowercase().split_whitespace().map(|t| t.to_string()).collect()).unwrap_or_default();
            let oy = get(&val, "overflow-y").map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty())
                .or_else(|| if ovs.len() > 1 { Some(ovs[1].clone()) } else { ovs.first().cloned() });
            if let Some(ov) = oy {
                if matches!(ov.as_str(), "auto" | "scroll" | "hidden" | "clip") {
                    st.ovy = Some(ov);
                }
            }
            // a box that is there but shows nothing: faded to nothing with no animation to bring
            // it back, or scaled to nothing (a drawer, a toast, a tooltip waiting to be opened)
            let an = format!("{} {}", get(&val, "animation").unwrap_or_default(), get(&val, "animation-name").unwrap_or_default());
            if invisible_style(get(&val, "opacity").as_deref(), &an, &get(&val, "transform").unwrap_or_default()) {
                st.invisible = true;
            }
            // partly faded: drawn, then mixed into what is under it by this much
            st.fade = fade_of(get(&val, "opacity").as_deref());
            if let Some(pe) = get(&val, "pointer-events") {
                st.inert = pe.trim().to_ascii_lowercase() == "none";
            }
            if let Some(ws) = get(&val, "white-space") {
                let ws = ws.trim().to_ascii_lowercase();
                st.nowrap = ws == "nowrap" || ws == "pre";
                st.ws = match ws.as_str() {
                    "pre" => 2,
                    "pre-wrap" | "break-spaces" => 3,
                    "pre-line" => 4,
                    _ => 0,
                };
            }
            for k in ["overflow-wrap", "word-wrap", "word-break"] {
                if let Some(v) = get(&val, k) {
                    match v.trim().to_ascii_lowercase().as_str() {
                        "anywhere" | "break-word" | "break-all" => st.wrap_any = true,
                        "normal" | "keep-all" => st.wrap_any = false,
                        _ => {}
                    }
                }
            }
            if let Some(to) = get(&val, "text-overflow") {
                st.ellipsis = to.trim().to_ascii_lowercase() == "ellipsis";
            }
            // a list item's marker (inherited): the shorthand's first word that names one
            let lt_ = get(&val, "list-style-type");
            let sh_ = get(&val, "list-style");
            let ua_lt = ua.iter().any(|p| p == "list-style-type") && !ua.iter().any(|p| p == "list-style");
            let lsv = match (lt_, sh_) {
                (Some(_), Some(sh)) if ua_lt => Some(sh),
                (None, Some(sh)) => Some(sh),
                (lt, _) => lt,
            };
            if let Some(lsv) = lsv {
                if let Some(w) = words(&lsv.to_ascii_lowercase()).into_iter().find(|w| LIST_TYPES.contains(&w.as_str())) {
                    st.lst = Some(w);
                }
            }
            // tables: a cell's vertical-align (inherit: its row's), how the borders meet, the
            // space between cells, fixed column widths, a caption under the table
            if let Some(va) = get(&val, "vertical-align") {
                let va = va.trim().to_ascii_lowercase();
                if va == "inherit" {
                    if parent.valign.is_some() {
                        st.valign = parent.valign.clone();
                    }
                } else if !va.is_empty() {
                    st.valign = Some(va);
                }
            }
            if let Some(bc) = get(&val, "border-collapse") {
                let bc = bc.trim().to_ascii_lowercase();
                if bc == "collapse" {
                    st.collapse = true;
                } else if !bc.is_empty() {
                    st.collapse = false;
                }
            }
            if let Some(bs) = get(&val, "border-spacing") {
                let ws = words(&bs);
                if let Some(h0) = ws.first() {
                    let hs = length(h0, st.font_size, pfs, panel);
                    let vs = match ws.get(1) {
                        Some(v1) => length(v1, st.font_size, pfs, panel),
                        None => hs,
                    };
                    if let (Some(hs), Some(vs)) = (hs, vs) {
                        if hs >= 0.0 && vs >= 0.0 {
                            st.spacing = Some((hs, vs));
                        }
                    }
                }
            }
            if get(&val, "table-layout").map(|t| t.trim().to_ascii_lowercase()) == Some("fixed".to_string()) {
                st.table_fixed = true;
            }
            if let Some(cs) = get(&val, "caption-side") {
                let cs = cs.trim().to_ascii_lowercase();
                if cs == "bottom" {
                    st.caption_bottom = true;
                } else if !cs.is_empty() {
                    st.caption_bottom = false;
                }
            }
        }
        if let Some(gap) = get(&val, "column-gap").or_else(|| get(&val, "grid-column-gap")).or_else(|| get(&val, "gap")).or_else(|| get(&val, "grid-gap")) {
            if let Some(last) = words(&gap).last() {
                if let Some(x) = length(last, st.font_size, pfs, panel) {
                    st.gap = Some(x);
                }
            }
        }
        if let Some(pd) = get(&val, "padding") {
            if let Some(first) = words(&pd).first() {
                if let Some(x) = length(first, st.font_size, pfs, panel) {
                    st.padding = Some(x);
                }
            }
        }
        // ---- the box model, for the layout engine (the reference styler's _box_model)
        {
            let em = st.font_size;
            let sides = ["top", "right", "bottom", "left"];
            let box_len = |v: &str| -> Option<BoxLen> {
                let v = v.trim().to_ascii_lowercase();
                if v == "auto" {
                    return Some(BoxLen::Auto);
                }
                if let Some(p) = v.strip_suffix('%') {
                    return p.trim().parse::<f64>().ok().map(BoxLen::Pct);
                }
                if v.contains('%') {
                    // a percentage inside calc(), min(), max() or clamp(): of the containing
                    // block, known only when the page is laid out
                    return rel_len(&v, em, panel);
                }
                length(&v, em, 0.0, panel).map(BoxLen::Px)
            };
            let sides4 = |v: &str| -> Option<[BoxLen; 4]> {
                let parts: Vec<Option<BoxLen>> = words(v).iter().take(4).map(|x| box_len(x)).collect();
                if parts.is_empty() || parts.iter().any(|p| p.is_none()) {
                    return None;
                }
                let p: Vec<BoxLen> = parts.into_iter().flatten().collect();
                Some(match p.len() {
                    1 => [p[0], p[0], p[0], p[0]],
                    2 => [p[0], p[1], p[0], p[1]],
                    3 => [p[0], p[1], p[2], p[1]],
                    _ => [p[0], p[1], p[2], p[3]],
                })
            };
            let border_width = |v: &str| -> f64 {
                let v = v.trim().to_ascii_lowercase();
                if v.is_empty() || v == "none" || v == "0" || v == "0px" || format!(" {}", v).contains(" none") || v.contains("hidden") {
                    return 0.0;
                }
                for w in words(&v) {
                    match w.as_str() {
                        "thin" => return 1.0,
                        "medium" => return 3.0,
                        "thick" => return 5.0,
                        _ => {}
                    }
                    if let Some(px) = length(&w, em, 0.0, panel) {
                        return px;
                    }
                }
                3.0
            };
            let mut margin = get(&val, "margin").and_then(|m| sides4(&m)).unwrap_or([BoxLen::Px(0.0); 4]);
            let mut pad = get(&val, "padding").and_then(|m| sides4(&m)).unwrap_or([BoxLen::Px(0.0); 4]);
            let mut bw = [0.0f64; 4];
            if let Some(b) = get(&val, "border") {
                let w = border_width(&b);
                bw = [w; 4];
            }
            if let Some(b) = get(&val, "border-width") {
                if let Some(w) = sides4(&b) {
                    if w.iter().all(|x| matches!(x, BoxLen::Px(_))) {
                        for (i, x) in w.iter().enumerate() {
                            if let BoxLen::Px(p) = x {
                                bw[i] = *p;
                            }
                        }
                    }
                }
            }
            if let Some(b) = get(&val, "border-style") {
                let b = b.trim().to_ascii_lowercase();
                if b == "none" || b == "hidden" {
                    bw = [0.0; 4];
                }
            }
            for (i, side) in sides.iter().enumerate() {
                if let Some(m) = get(&val, &format!("margin-{}", side)) {
                    if let Some(x) = box_len(&m) {
                        margin[i] = x;
                    }
                }
                if let Some(p) = get(&val, &format!("padding-{}", side)) {
                    if let Some(x) = box_len(&p) {
                        if x != BoxLen::Auto {
                            pad[i] = x;
                        }
                    }
                }
                if let Some(b) = get(&val, &format!("border-{}", side)) {
                    bw[i] = border_width(&b);
                }
                if let Some(b) = get(&val, &format!("border-{}-width", side)) {
                    if let Some(x) = length(&b, em, 0.0, panel) {
                        bw[i] = x;
                    }
                }
            }
            st.margin4 = margin;
            st.padding4 = pad;
            st.border4 = bw;
            // each side's line: the border's, then border-style's one to four, then a side's own
            // (its shorthand, then its -style)
            let style_of = |w: &str| -> Option<u8> {
                match w {
                    "dashed" => Some(1),
                    "dotted" => Some(2),
                    "solid" | "double" | "groove" | "ridge" | "inset" | "outset" => Some(0),
                    _ => None,
                }
            };
            let mut bst = [0u8; 4];
            if let Some(b) = get(&val, "border") {
                if let Some(k) = words(&b.to_ascii_lowercase()).iter().find_map(|w| style_of(w)) {
                    bst = [k; 4];
                }
            }
            if let Some(b) = get(&val, "border-style") {
                let ks: Vec<u8> = words(&b.to_ascii_lowercase()).iter().filter_map(|w| style_of(w)).collect();
                match ks.len() {
                    1 => bst = [ks[0]; 4],
                    2 => bst = [ks[0], ks[1], ks[0], ks[1]],
                    3 => bst = [ks[0], ks[1], ks[2], ks[1]],
                    4 => bst = [ks[0], ks[1], ks[2], ks[3]],
                    _ => {}
                }
            }
            for (i, side) in sides.iter().enumerate() {
                if let Some(b) = get(&val, &format!("border-{}", side)) {
                    if let Some(k) = words(&b.to_ascii_lowercase()).iter().find_map(|w| style_of(w)) {
                        bst[i] = k;
                    }
                }
                if let Some(b) = get(&val, &format!("border-{}-style", side)) {
                    if let Some(k) = style_of(b.trim().to_ascii_lowercase().as_str()) {
                        bst[i] = k;
                    }
                }
            }
            st.bst = bst;
            st.margin_set = get(&val, "margin").is_some() || sides.iter().any(|s| get(&val, &format!("margin-{}", s)).is_some());
            st.padding_set = get(&val, "padding").is_some() || sides.iter().any(|s| get(&val, &format!("padding-{}", s)).is_some());
            st.border_set = ["border", "border-width", "border-style", "border-color"].iter().any(|k| get(&val, k).is_some())
                || sides.iter().any(|s| get(&val, &format!("border-{}", s)).is_some());
            st.fs_own = get(&val, "font-size").is_some() || get(&val, "font").is_some();
            for &(k, slot) in [("width", 0usize), ("height", 1), ("min-width", 2), ("max-width", 3), ("min-height", 4), ("max-height", 5)].iter() {
                if let Some(v) = get(&val, k) {
                    if slot == 0 {
                        // a width by what is in the box
                        st.fit = fit_word(&v);
                    }
                    if let Some(x) = box_len(&v) {
                        if !(slot >= 2 && x == BoxLen::Auto) {
                            match slot {
                                0 => st.width = Some(x),
                                1 => st.height = Some(x),
                                2 => st.min_width = Some(x),
                                3 => st.max_width = Some(x),
                                4 => st.min_height = Some(x),
                                _ => st.max_height = Some(x),
                            }
                        }
                    }
                }
            }
            // line height (inherited): a bare number is kept as one, so each element's own font
            // scales it; a length is worked out where it is said
            let lhv = get(&val, "line-height").map(|v| v.trim().to_ascii_lowercase()).unwrap_or_default();
            if lhv == "normal" {
                st.lh_f = None;
                st.line_height = None;
            } else if !lhv.is_empty() && lhv != "inherit" {
                if let Ok(n) = lhv.parse::<f64>() {
                    st.lh_f = Some(n);
                    st.line_height = Some(n * em);
                } else if let Some(x) = length(&lhv, em, em, panel) {
                    st.lh_f = None;
                    st.line_height = Some(x);
                }
            } else if let Some(fct) = st.lh_f {
                st.line_height = Some(fct * em);
            }
            if get(&val, "box-sizing").map(|b| b.trim().to_ascii_lowercase()) == Some("border-box".to_string()) {
                st.border_box = true;
            }
            // place-items and place-self: down, then across (the one value both ways); the
            // longhands said after them win
            for &(k, items) in [("place-items", true), ("place-self", false)].iter() {
                if let Some(v) = get(&val, k) {
                    let v = v.trim().to_ascii_lowercase();
                    let mut w = v.split_whitespace();
                    let a = w.next().unwrap_or("").to_string();
                    let j = w.next().map(|s| s.to_string()).unwrap_or_else(|| a.clone());
                    if !a.is_empty() {
                        if items {
                            st.align_items = Some(a);
                            st.justify_items = Some(j);
                        } else {
                            st.align_self = Some(a);
                            st.justify_self = Some(j);
                        }
                    }
                }
            }
            for &(k, slot) in [("justify-content", 0usize), ("align-items", 1), ("align-self", 2), ("align-content", 3), ("justify-items", 4), ("justify-self", 5)].iter() {
                if let Some(v) = get(&val, k) {
                    let v = v.trim().to_ascii_lowercase();
                    match slot {
                        0 => st.justify = Some(v),
                        1 => st.align_items = Some(v),
                        2 => st.align_self = Some(v),
                        3 => st.align_content = Some(v),
                        4 => st.justify_items = Some(v),
                        _ => st.justify_self = Some(v),
                    }
                }
            }
            if let Some((_, shrink, basis)) = &flex {
                st.shrink = Some(*shrink);
                st.basis = basis.as_deref().and_then(box_len).filter(|b| *b != BoxLen::Auto);
            }
            if let Some(s) = get(&val, "flex-shrink") {
                if let Some(first) = s.split_whitespace().next() {
                    if let Ok(x) = first.parse::<f64>() {
                        st.shrink = Some(x.max(0.0));
                    }
                }
            }
            if let Some(b) = get(&val, "flex-basis") {
                let bl = b.trim().to_ascii_lowercase();
                if bl == "auto" || bl == "content" {
                    st.basis = None;
                } else if let Some(x) = box_len(&bl) {
                    st.basis = Some(x);
                }
            }
            if let Some(g) = get(&val, "row-gap").or_else(|| get(&val, "gap")) {
                if let Some(first) = words(&g).first() {
                    if let Some(x) = length(first, em, pfs, panel) {
                        st.row_gap = Some(x);
                    }
                }
            }
            if let Some(p) = get(&val, "position") {
                let p = p.trim().to_ascii_lowercase();
                if p == "fixed" || p == "sticky" || p == "absolute" || p == "relative" {
                    st.position = Some(p);
                    // inset: top right bottom left (1 to 4 values, as margin); a side of its own wins
                    let ins: Vec<String> = match get(&val, "inset") {
                        Some(s) => words(&s),
                        None => Vec::new(),
                    };
                    for i in 0..4usize {
                        let side = ["top", "right", "bottom", "left"][i];
                        let own: Option<String> = get(&val, side).map(|s| s.to_string()).filter(|s| !s.is_empty());
                        let from_inset: Option<String> = if ins.is_empty() {
                            None
                        } else {
                            let k = match i {
                                0 => 0,
                                1 => {
                                    if ins.len() > 1 { 1 } else { 0 }
                                }
                                2 => {
                                    if ins.len() > 2 { 2 } else { 0 }
                                }
                                _ => {
                                    if ins.len() > 3 { 3 } else if ins.len() > 1 { 1 } else { 0 }
                                }
                            };
                            Some(ins[k].clone())
                        };
                        if let Some(raw) = own.or(from_inset) {
                            if let Some(x) = box_len(raw.as_str()) {
                                if x != BoxLen::Auto {
                                    match i {
                                        0 => st.pos_top = Some(x),
                                        1 => st.pos_right = Some(x),
                                        2 => st.pos_bottom = Some(x),
                                        _ => st.pos_left = Some(x),
                                    }
                                }
                            }
                        }
                    }
                    if let Some(z) = get(&val, "z-index") {
                        if let Ok(n) = z.trim().parse::<i32>() {
                            st.z = Some(n);
                        }
                    }
                }
            }
            if let Some(tr) = get(&val, "transform") {
                let tr = tr.trim().to_ascii_lowercase();
                if !tr.is_empty() && tr != "none" {
                    match transform_ops(&tr, &box_len) {
                        // more than a move: drawn through its matrix where the box is drawn
                        Some(ops) if !moves_only(&ops) => st.tf = ops,
                        _ => {
                            let (tx, ty) = translate_of(&tr, &box_len);
                            if tx.is_some() {
                                st.tx = tx;
                            }
                            if ty.is_some() {
                                st.ty = ty;
                            }
                        }
                    }
                }
            }
            if let Some(o) = get(&val, "transform-origin") {
                st.tfo = origin_of(&o, &box_len, true).map(|(x, y, z)| (x, y, z));
            }
            if let Some(d) = get(&val, "perspective") {
                let d = d.trim().to_ascii_lowercase();
                st.persp = if d == "none" { None } else { length(&d, em, 0.0, panel).filter(|v| *v > 0.0) };
            }
            if let Some(o) = get(&val, "perspective-origin") {
                st.pso = origin_of(&o, &box_len, false).map(|(x, y, _)| (x, y));
            }
            if let Some(v) = get(&val, "backface-visibility") {
                st.bfh = v.trim().eq_ignore_ascii_case("hidden");
            }
            if let Some(v) = get(&val, "transform-style") {
                st.p3d = v.trim().eq_ignore_ascii_case("preserve-3d");
            }
            if let Some(v) = get(&val, "resize") {
                st.resize_none = v.trim().eq_ignore_ascii_case("none");
            }
            if let Some(v) = get(&val, "aspect-ratio") {
                st.aspect = aspect_of(&v);
            }
            if let Some(v) = get(&val, "appearance").or_else(|| get(&val, "-webkit-appearance")) {
                st.app_none = v.trim().eq_ignore_ascii_case("none");
            }
        }
        if ctl {
            // a form control has the browser's own font (font: -webkit-small-control;
            // letter-spacing: normal) unless the page gives it one, inherit included (font:
            // inherit gives it the whole of its parent's: a segmented control's labels in the
            // page's own type)
            // (said: the page's styles name the property for this control at all. One it names
            // with a variable that is not set is not the browser's default either: it is the
            // parent's value, as a browser has it.)
            let said = |k: &str| val.iter().any(|(n, _)| n == k);
            if !said("font-family") && !font_inherit {
                st.ff = if tag == "textarea" { 1 } else { 0 };
            }
            if !said("font-style") && !font_inherit {
                st.italic = false;
            }
            if !said("letter-spacing") {
                st.ls = None;
            }
            // ... and the browser's own weight, case, line height, alignment and colour: none of
            // them its parent's unless the page says so on the control itself (a button in a
            // bold upper-case heading is neither; one in a page of tall lines is no taller)
            if !said("font-weight") && !font_inherit {
                st.font_weight = 400;
            }
            if !said("text-transform") {
                st.text_transform = None;
            }
            if !said("line-height") && !font_inherit {
                st.line_height = None;
                st.lh_f = None;
            }
            let typ = attrs.iter().find(|(k, _)| k == "type").map(|(_, v)| v.to_ascii_lowercase()).unwrap_or_default();
            let button = tag == "button" || (tag == "input" && matches!(typ.as_str(), "submit" | "button" | "reset"));
            if !said("text-align") {
                st.text_align = if button { Some("center".to_string()) } else { None };
            }
            if !said("color") {
                // black (white where its color-scheme is dark); greyed as a browser greys it
                // when the control is disabled
                let off = attrs.iter().any(|(k, _)| k == "disabled");
                st.color = Some(match (off, st.dark) {
                    (false, false) => (0, 0, 0, 1.0),
                    (false, true) => (255, 255, 255, 1.0),
                    (true, false) if button => (16, 16, 16, 0.3),
                    (true, false) if tag == "select" => (128, 128, 128, 1.0),
                    (true, false) => (84, 84, 84, 1.0),
                    (true, true) if button => (255, 255, 255, 0.3),
                    (true, true) => (170, 170, 170, 1.0),
                });
            } else {
                st.color_own = true;
            }
        }
        let alone = ctl || st.display.as_deref().map(|d| d.starts_with("inline-")).unwrap_or(false) || matches!(st.position.as_deref(), Some("absolute") | Some("fixed"));
        if parent.deco != 0 && alone {
            // a decoration does not reach into a box laid out on its own (an inline block, a box
            // out of the flow): only what it says itself
            let own = get(&val, "text-decoration-line").or_else(|| get(&val, "text-decoration")).map(|dl| deco_bits(&words(&dl.to_ascii_lowercase()))).unwrap_or(0);
            if own != 0 {
                st.deco = own;
            } else {
                st.deco = 0;
                st.deco_c = None;
            }
        }
        if let Some(v) = get(&val, "box-shadow") {
            st.shadows = shadows_of(&v, st.font_size, st.color, panel, false);
            st.ishadows = shadows_of(&v, st.font_size, st.color, panel, true);
        }
        if let Some(v) = get(&val, "filter") {
            st.dshadow = drop_shadow_of(&v, st.font_size, st.color, panel);
        }
        st
    }

    /// Every element's computed style, top-down in document order (index 0: the root's).
    pub fn compute_all(&self, dom: &Dom, panel: &Panel) -> Vec<Computed> {
        let mut out: Vec<Computed> = Vec::with_capacity(dom.nodes.len());
        let meta = dom.nodes.iter().find(|n| n.tag == "meta" && n.attrs.iter().any(|(k, v)| k == "name" && v.trim().eq_ignore_ascii_case("color-scheme")));
        *self.meta_scheme.borrow_mut() = meta.and_then(|n| n.attrs.iter().find(|(k, _)| k == "content").map(|(_, v)| v.clone()));
        out.push(root_style());
        // the root element's own lengths are in the initial rem; everything under it in its
        set_rem_px(ROOT_PX);
        let mut rooted = false;
        for i in 1..dom.nodes.len() {
            let top = !matches!(dom.nodes[i].parent, Some(p) if p != 0);
            let parent = match dom.nodes[i].parent {
                Some(p) if p != 0 => out[p].clone(),
                _ => root_style(),
            };
            let c = self.compute(dom, i, &parent, panel);
            if top && !rooted && dom.nodes[i].tag == "html" {
                rooted = true;
                set_rem_px(c.font_size);
            }
            out.push(c);
        }
        out
    }
}

fn hexa(c: Rgba) -> Value {
    Value::Str(format!("#{:02x}{:02x}{:02x}/{:.2}", c.0.max(0).min(255), c.1.max(0).min(255), c.2.max(0).min(255), c.3))
}

/// For tools/csscheck.py: the computed values that matter, normalised, per element.
pub fn dump_computed(dom: &Dom, styler: &Styler, panel: &Panel) -> Value {
    let all = styler.compute_all(dom, panel);
    let mut out: Vec<Value> = Vec::new();
    for i in 1..dom.nodes.len() {
        let c = &all[i];
        let mut d = dump_one(c);
        // its ::before and ::after: their styles and the text they generate
        for (k, ps) in [("::before", &c.before), ("::after", &c.after)] {
            if let Some(ps) = ps {
                let mut pd = dump_one(ps);
                pd.push(("gen".to_string(), Value::Str(ps.gen.clone().unwrap_or_default())));
                pd.sort_by(|a, b| a.0.cmp(&b.0));
                d.push((k.to_string(), Value::Obj(pd)));
            }
        }
        d.sort_by(|a, b| a.0.cmp(&b.0));
        out.push(Value::Obj(vec![("t".to_string(), Value::Str(dom.nodes[i].tag.clone())), ("c".to_string(), Value::Obj(d))]));
    }
    Value::Arr(out)
}

/// One computed style as the CSS MATCH check compares it.
fn dump_one(c: &Computed) -> Vec<(String, Value)> {
    {
        let mut d: Vec<(String, Value)> = Vec::new();
        let num = |x: f64| Value::Str(format!("{:.2}", x));
        d.push(("fs".to_string(), num(c.font_size)));
        d.push(("fw".to_string(), Value::Int(c.font_weight as i64)));
        d.push(("fs_set".to_string(), Value::Bool(c.fs_set)));
        if let Some(t) = &c.text_transform { d.push(("tt".to_string(), Value::Str(t.clone()))); }
        if let Some(t) = &c.text_align { d.push(("ta".to_string(), Value::Str(t.clone()))); }
        if let Some(cc) = c.color { d.push(("color".to_string(), hexa(cc))); }
        if let Some(cc) = c.bg { d.push(("bg".to_string(), hexa(cc))); }
        d.push(("bg_eff".to_string(), hexa(c.bg_eff)));
        if let Some((a, b, dir)) = &c.grad { d.push(("grad".to_string(), Value::Arr(vec![hexa(*a), hexa(*b), Value::Str(dir.clone())]))); }
        if let Some(cc) = c.bd { d.push(("bd".to_string(), hexa(cc))); }
        if let Some(r) = c.r { d.push(("r".to_string(), Value::Int(r as i64))); }
        if c.rp > 0 { d.push(("rp".to_string(), Value::Int(c.rp as i64))); }
        if c.fade > 0 { d.push(("fade".to_string(), Value::Int(c.fade as i64))); }
        if let Some(g) = c.bga { d.push(("bga".to_string(), Value::Str(format!("{},{},{},{:.3}", g.0, g.1, g.2, g.3)))); }
        if c.hidden { d.push(("hidden".to_string(), Value::Bool(true))); }
        if c.fixed { d.push(("fixed".to_string(), Value::Bool(true))); }
        if let Some(x) = &c.display { d.push(("display".to_string(), Value::Str(x.clone()))); }
        d.push(("fd".to_string(), Value::Str(c.flex_direction.clone())));
        d.push(("fwrap".to_string(), Value::Str(c.flex_wrap.clone())));
        if let Some(g) = c.grow { d.push(("grow".to_string(), num(g))); }
        if c.order != 0 { d.push(("order".to_string(), Value::Int(c.order as i64))); }
        if !c.tf.is_empty() { d.push(("tf".to_string(), Value::Str(tf_text(&c.tf)))); }
        if let Some((x, y, z)) = c.tfo { d.push(("tfo".to_string(), Value::Str(format!("{} {} {:.2}", bl_text(x), bl_text(y), z)))); }
        if let Some(p) = c.persp { d.push(("persp".to_string(), Value::Str(format!("{:.2}", p)))); }
        if let Some((x, y)) = c.pso { d.push(("pso".to_string(), Value::Str(format!("{} {}", bl_text(x), bl_text(y))))); }
        if c.bfh { d.push(("bfh".to_string(), Value::Bool(true))); }
        if c.p3d { d.push(("p3d".to_string(), Value::Bool(true))); }
        if c.resize_none { d.push(("rsn".to_string(), Value::Bool(true))); }
        if let Some((r, a)) = c.aspect { d.push(("ar".to_string(), Value::Str(format!("{:.4}{}", r, if a { " auto" } else { "" })))); }
        if let Some(a) = c.accent { d.push(("accent".to_string(), hexa(a))); }
        if c.dark { d.push(("dark".to_string(), Value::Str("1".to_string()))); }
        if c.app_none { d.push(("app-none".to_string(), Value::Bool(true))); }
        if c.snap_x != 0 { d.push(("snap-x".to_string(), Value::Int(c.snap_x as i64))); }
        if c.snap_al != 0 { d.push(("snap-al".to_string(), Value::Int(c.snap_al as i64))); }
        if let Some(g) = &c.grid { d.push(("grid".to_string(), Value::Str(g.clone()))); }
        if let Some(g) = &c.grid_col { d.push(("gcol".to_string(), Value::Str(g.clone()))); }
        if let Some(g) = &c.grid_rows { d.push(("grows".to_string(), Value::Str(g.clone()))); }
        if let Some(g) = &c.grid_row { d.push(("grow_at".to_string(), Value::Str(g.clone()))); }
        if let Some(g) = &c.grid_col_start { d.push(("gcs".to_string(), Value::Str(g.clone()))); }
        if let Some(g) = &c.grid_col_end { d.push(("gce".to_string(), Value::Str(g.clone()))); }
        if let Some(g) = &c.ovx { d.push(("ovx".to_string(), Value::Str(g.clone()))); }
        if let Some(g) = &c.ovy { d.push(("ovy".to_string(), Value::Str(g.clone()))); }
        if c.invisible { d.push(("invisible".to_string(), Value::Bool(true))); }
        if c.inert { d.push(("inert".to_string(), Value::Bool(true))); }
        if c.nowrap { d.push(("nowrap".to_string(), Value::Bool(true))); }
        if c.ws != 0 { d.push(("ws".to_string(), Value::Int(c.ws as i64))); }
        if let Some(g) = c.gap { d.push(("gap".to_string(), num(g))); }
        if let Some(p) = c.padding { d.push(("padding".to_string(), num(p))); }
        d.push(("margin4".to_string(), Value::Arr(c.margin4.iter().map(|x| box_len_value(*x)).collect())));
        d.push(("padding4".to_string(), Value::Arr(c.padding4.iter().map(|x| box_len_value(*x)).collect())));
        d.push(("border4".to_string(), Value::Arr(c.border4.iter().map(|x| num(*x)).collect())));
        for &(k, b) in [("margin-set", c.margin_set), ("padding-set", c.padding_set), ("border-set", c.border_set), ("fs-own", c.fs_own), ("color-own", c.color_own), ("border-box", c.border_box)].iter() {
            if b { d.push((k.to_string(), Value::Bool(true))); }
        }
        for &(k, x) in [("width", c.width), ("height", c.height), ("min-width", c.min_width), ("max-width", c.max_width), ("min-height", c.min_height), ("max-height", c.max_height), ("basis", c.basis), ("pos-top", c.pos_top), ("pos-bottom", c.pos_bottom)].iter() {
            if let Some(x) = x { d.push((k.to_string(), box_len_value(x))); }
        }
        if let Some(x) = c.line_height { d.push(("line-height".to_string(), num(x))); }
        for &(k, x) in [("justify-content", &c.justify), ("align-items", &c.align_items), ("align-self", &c.align_self), ("align-content", &c.align_content), ("justify-items", &c.justify_items), ("justify-self", &c.justify_self), ("position", &c.position)].iter() {
            if let Some(x) = x { d.push((k.to_string(), Value::Str(x.clone()))); }
        }
        if c.fit > 0 { d.push(("fit".to_string(), Value::Int(c.fit as i64))); }
        for &(k, x) in [("shrink", c.shrink), ("row-gap", c.row_gap)].iter() {
            if let Some(x) = x { d.push((k.to_string(), num(x))); }
        }
        if let Some(x) = &c.valign { d.push(("va".to_string(), Value::Str(x.clone()))); }
        if c.collapse { d.push(("bcol".to_string(), Value::Bool(true))); }
        if let Some((h, v)) = c.spacing { d.push(("bsp".to_string(), Value::Arr(vec![num(h), num(v)]))); }
        if c.caption_bottom { d.push(("capb".to_string(), Value::Bool(true))); }
        if c.table_fixed { d.push(("tfix".to_string(), Value::Bool(true))); }
        if c.ff != 0 { d.push(("ff".to_string(), Value::Int(c.ff as i64))); }
        if c.italic { d.push(("it".to_string(), Value::Bool(true))); }
        if let Some(x) = c.ls { d.push(("ls".to_string(), num(x))); }
        if c.ellipsis { d.push(("ell".to_string(), Value::Bool(true))); }
        if let Some(x) = &c.lst { d.push(("lst".to_string(), Value::Str(x.clone()))); }
        if c.bd4.iter().any(|x| x.is_some()) {
            d.push(("bd4".to_string(), Value::Str(c.bd4.iter().map(|x| x.map(|x| format!("{},{},{}", x.0, x.1, x.2)).unwrap_or_else(|| "-".to_string())).collect::<Vec<_>>().join(" "))));
        }
        if c.deco != 0 { d.push(("td".to_string(), Value::Int(c.deco as i64))); }
        if let Some(x) = c.deco_c { d.push(("tdc".to_string(), Value::Str(format!("{},{},{}", x.0, x.1, x.2)))); }
        if let Some(s) = c.dshadow {
            d.push(("dsh".to_string(), Value::Str(format!("{:.2},{:.2},{:.2},{},{},{},{:.2}", s.0, s.1, s.2, s.3 .0, s.3 .1, s.3 .2, s.3 .3))));
        }
        for (key, list) in [("shadow", &c.shadows), ("ishadow", &c.ishadows)] {
            if !list.is_empty() {
                d.push((key.to_string(), Value::Str(list.iter().map(|s| format!("{:.2},{:.2},{:.2},{:.2},{},{},{},{:.2}", s.0, s.1, s.2, s.3, s.4 .0, s.4 .1, s.4 .2, s.4 .3)).collect::<Vec<_>>().join(";"))));
            }
        }
        if !c.grads.is_empty() {
            d.push(("grads".to_string(), Value::Str(c.grads.iter().map(grad_text).collect::<Vec<_>>().join(" / "))));
        }
        if c.bg_geo.iter().any(|g| *g != BG_GEO) {
            d.push(("bggeo".to_string(), Value::Str(c.bg_geo.iter().map(geo_text).collect::<Vec<_>>().join(" / "))));
        }
        if !c.tsh.is_empty() {
            d.push(("tsh".to_string(), Value::Str(c.tsh.iter().map(|t| format!("{:.2},{:.2},{:.2},{}", t.0, t.1, t.2, t.3.map(|c| format!("{},{},{},{:.2}", c.0, c.1, c.2, c.3)).unwrap_or_else(|| "-".to_string()))).collect::<Vec<_>>().join(";"))));
        }
        if let Some(x) = c.bgc {
            d.push(("bgc".to_string(), Value::Str(format!("{},{},{},{:.2}", x.0, x.1, x.2, x.3))));
        }
        if c.bst.iter().any(|k| *k != 0) {
            d.push(("bst".to_string(), Value::Str(c.bst.iter().map(|k| k.to_string()).collect::<Vec<_>>().join(" "))));
        }
        d.sort_by(|a, b| a.0.cmp(&b.0));
        d
    }
}

/// An svg's width or height attribute as a CSS length (a bare number is px), or None where it is
/// not one (an svg's width and height are its CSS width and height, as presentational hints).
/// Model: hom3os_screens._svg_dim.
fn svg_dim(v: &str) -> Option<String> {
    let t = v.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
    let b = t.as_bytes();
    let mut i = 0;
    if i < b.len() && b[i] == b'+' {
        i += 1;
    }
    let st = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i > st;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let f = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        digits = digits || i > f;
    }
    if !digits {
        return None;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let e = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > e {
            i = j;
        }
    }
    let unit = t[i..].to_ascii_lowercase();
    if unit.is_empty() {
        return Some(format!("{}px", t));
    }
    if ["px", "em", "rem", "ex", "ch", "vw", "vh", "vmin", "vmax", "cm", "mm", "in", "pt", "pc", "%"].contains(&unit.as_str()) {
        return Some(t.to_string());
    }
    None
}

/// An image's width or height attribute as a CSS length, as HTML reads a dimension: its leading
/// number in px, or a percentage when a % follows it (what else follows is not read); None where
/// it does not start with one. Model: hom3os_screens._img_dim.
fn img_dim(v: &str) -> Option<String> {
    let t = v.trim_start_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
    let b = t.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i > 0;
    if i < b.len() && b[i] == b'.' {
        let f = i + 1;
        let mut j = f;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > f {
            digits = true;
            i = j;
        }
    }
    if !digits {
        return None;
    }
    Some(format!("{}{}", &t[..i], if i < b.len() && b[i] == b'%' { "%" } else { "px" }))
}

/// The presentational hints of an element: an svg's and an image's width and height attributes.
/// Model: hom3os_screens._pres_hints.
fn pres_hints(n: &Rec) -> Vec<(String, String)> {
    let dim: fn(&str) -> Option<String> = match n.tag.as_str() {
        "svg" => svg_dim,
        "img" => img_dim,
        _ => return Vec::new(),
    };
    ["width", "height"].iter().filter_map(|k| n.attr(k).and_then(dim).map(|v| (k.to_string(), v))).collect()
}
