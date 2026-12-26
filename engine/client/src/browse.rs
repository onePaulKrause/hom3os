//! The web window: HOM3's own browser, opened by the app's Portal (web mode). A page from the
//! web is fetched by web.rs (its own connections, TLS and cookies), its stylesheets and images
//! with it, and laid out by the engine's own layout as the app's pages are. Its links, forms,
//! fields, checkboxes and dropdowns are marked for the engine (data-h3) as page mode marks the
//! app's; its scripts are not run. Everything a window holds — cookies, connections,
//! pages, fetched files — goes when it closes. Downloads are asked for, then saved where the
//! opener said (the app's portal/downloads), never over another file.

use crate::html::{El, Node};
use crate::json::{self, Value};
use crate::url::{self, Url};
use crate::web::{self, Sink, Web};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

pub const MAX_SHEETS: usize = 24;
/// Pictures a page may bring in (its first ones, in the page's order); the bytes stop at
/// MAX_TOTAL and the decoded pictures at layout::WEB_IMAGE_BUDGET before that.
pub const MAX_IMAGES: usize = 200;
pub const MAX_TOTAL: usize = 32 * 1024 * 1024;
/// A page's parts fetched at once, each over its own connection (what a browser opens to one
/// site: six).
pub const AT_ONCE: usize = 6;
/// The window is told of pictures that came in at most this often (each time, the page is
/// laid out again).
const TELL_MS: u128 = 250;
/// The address field in the window's bar (a field name no page can take).
pub const ADDRESS: &str = "hom3web:address";

/// The browser's own stylesheet for web pages, before the page's (what a browser gives a page
/// that says nothing: white paper, black text, margins, blue links).
const WEB_UA: &str = "html{color:#000000;font-family:serif;font-size:16px}\
body{margin:8px}\
p,blockquote,figure,dl,ul,ol,pre,menu{margin-top:1em;margin-bottom:1em}\
h1{margin-top:.67em;margin-bottom:.67em}h2{margin-top:.83em;margin-bottom:.83em}h3{margin-top:1em;margin-bottom:1em}\
h4{margin-top:1.33em;margin-bottom:1.33em}h5{margin-top:1.67em;margin-bottom:1.67em}h6{margin-top:2.33em;margin-bottom:2.33em}\
ul,ol,menu{padding-left:40px}blockquote,figure{margin-left:40px;margin-right:40px}dd{margin-left:40px}\
a[href]{color:#0000ee}pre{white-space:pre}hr{border:0;border-top:1px solid #9a9a9a;margin:.5em 0}\
head,script,style,template,title,meta,link,base{display:none}";

// ------------------------------------------------------------------- what the window fetched

static STORE: Mutex<Option<HashMap<(u64, String), Arc<Vec<u8>>>>> = Mutex::new(None);
static NEXT_SID: AtomicU64 = AtomicU64::new(1);

fn put(sid: u64, url: &str, bytes: Vec<u8>) {
    if let Ok(mut g) = STORE.lock() {
        g.get_or_insert_with(HashMap::new).insert((sid, url.to_string()), Arc::new(bytes));
    }
}

fn get(sid: u64, url: &str) -> Option<Arc<Vec<u8>>> {
    STORE.lock().ok()?.as_ref()?.get(&(sid, url.to_string())).cloned()
}

/// Everything a window fetched, gone (its close), with its pictures as decoded.
pub fn burn(sid: u64) {
    if let Ok(mut g) = STORE.lock() {
        if let Some(m) = g.as_mut() {
            m.retain(|(s, _), _| *s != sid);
        }
    }
    crate::layout::web_pictures_forget(sid);
}

/// The window a page's folders name: page nodes of the web window carry [["@web", sid]].
pub fn sid_of(dirs: &[(String, String)]) -> Option<u64> {
    dirs.iter().find(|(k, _)| k == "@web").and_then(|(_, v)| v.parse().ok())
}

/// A stylesheet the page links, as its window fetched it (css.rs reads through here).
pub fn sheet(dirs: &[(String, String)], href: &str) -> Option<String> {
    let sid = sid_of(dirs)?;
    get(sid, href).map(|b| String::from_utf8_lossy(&b).to_string())
}

/// An image the page shows, as its window fetched it (layout.rs reads through here).
pub fn image(dirs: &[(String, String)], src: &str) -> Option<Arc<Vec<u8>>> {
    get(sid_of(dirs)?, src)
}

// ------------------------------------------------------------------------------- text and CSS

/// The page's bytes as text: its charset from the header, else from a meta in its first
/// bytes; UTF-8, ISO-8859-1 and windows-1252 understood (others read as UTF-8).
pub fn decode(body: &[u8], content_type: &str) -> String {
    let find = |s: &str| -> Option<String> {
        let low = s.to_ascii_lowercase();
        let i = low.find("charset=")?;
        let rest = &low[i + 8..];
        let v: String = rest.trim_start_matches(['"', '\'']).chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        Some(v)
    };
    let cs = find(content_type).or_else(|| find(&String::from_utf8_lossy(&body[..body.len().min(2048)]))).unwrap_or_default();
    if matches!(cs.as_str(), "iso-8859-1" | "latin1" | "windows-1252" | "cp1252" | "us-ascii" | "ascii") {
        body.iter()
            .map(|b| {
                let c = *b as u32;
                let c = crate::html::CP1252.iter().find(|(k, _)| *k == c).map(|(_, v)| *v).unwrap_or(c);
                char::from_u32(c).unwrap_or('\u{fffd}')
            })
            .collect()
    } else {
        String::from_utf8_lossy(body.strip_prefix(&[0xef, 0xbb, 0xbf][..]).unwrap_or(body)).to_string()
    }
}

/// CSS with every url(...) made absolute against base; the images it names.
pub fn css_urls(css: &str, base: &Url, found: &mut Vec<Url>) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(i) = rest.to_ascii_lowercase().find("url(") {
        out.push_str(&rest[..i + 4]);
        let after = &rest[i + 4..];
        let end = match after.find(')') {
            Some(e) => e,
            None => {
                out.push_str(after);
                return out;
            }
        };
        let raw = after[..end].trim().trim_matches(|c| c == '"' || c == '\'');
        if raw.starts_with("data:") || raw.is_empty() {
            out.push_str(&after[..end]);
        } else {
            match base.join(raw) {
                Ok(u) => {
                    let h = u.page();
                    found.push(u);
                    out.push('"');
                    out.push_str(&h.replace('"', "%22"));
                    out.push('"');
                }
                Err(_) => out.push_str(&after[..end]),
            }
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// The @import rules at the top of a stylesheet: their addresses.
fn imports(css: &str, base: &Url) -> Vec<Url> {
    let mut out = Vec::new();
    for stmt in css.split(';').take(40) {
        let s = stmt.trim();
        let low = s.to_ascii_lowercase();
        if !low.starts_with("@import") {
            if low.starts_with("@charset") || low.is_empty() || low.starts_with("/*") {
                continue;
            }
            break;
        }
        let arg = s[7..].trim();
        let target = if arg.to_ascii_lowercase().starts_with("url(") {
            arg[4..].split(')').next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'').to_string()
        } else {
            arg.trim_start_matches(['"', '\'']).split(['"', '\'']).next().unwrap_or("").to_string()
        };
        if let Ok(u) = base.join(&target) {
            out.push(u);
        }
    }
    out
}

/// The best candidate of a srcset for a screen this wide (the smallest at least as wide, else
/// the widest; density descriptors by the screen's).
fn pick_srcset(srcset: &str, want_w: i32) -> Option<String> {
    let mut best: Option<(i32, String)> = None;
    let mut widest: Option<(i32, String)> = None;
    for cand in srcset.split(',') {
        let mut it = cand.split_whitespace();
        let u = match it.next() {
            Some(u) => u.to_string(),
            None => continue,
        };
        let d = it.next().unwrap_or("1x");
        let w = if let Some(n) = d.strip_suffix('w') {
            n.parse::<i32>().unwrap_or(0)
        } else if let Some(x) = d.strip_suffix('x') {
            (x.parse::<f64>().unwrap_or(1.0) * 400.0) as i32
        } else {
            0
        };
        if w >= want_w && best.as_ref().map(|(bw, _)| w < *bw).unwrap_or(true) {
            best = Some((w, u.clone()));
        }
        if widest.as_ref().map(|(ww, _)| w > *ww).unwrap_or(true) {
            widest = Some((w, u));
        }
    }
    best.or(widest).map(|(_, u)| u)
}

// ----------------------------------------------------------------------- the page, annotated

/// A form on the page: (its number as the controls name it, where it goes, how).
#[derive(Clone, Debug)]
pub struct Form {
    pub id: String,
    pub action: Url,
    pub post: bool,
    pub multipart: bool,
}

#[derive(Clone, Debug)]
pub struct Control {
    /// the engine's name for it (unique on the page)
    pub key: String,
    pub form: String,
    /// its name in the form (what is sent)
    pub name: String,
    pub kind: String,
    /// the value it starts with (text), or sends when checked (checkbox, radio)
    pub value: String,
    pub on: bool,
}

struct Ann {
    /// tracking pixels left out
    pixels: usize,
    base: Url,
    sheets: Vec<Url>,
    images: Vec<Url>,
    /// images the page's CSS names (backgrounds): not fetched while the engine does not draw them
    css_images: Vec<Url>,
    forms: Vec<Form>,
    controls: Vec<Control>,
    hidden: Vec<Value>,
    form_ids: HashMap<String, String>,
    cur_form: Vec<String>,
    title: String,
    refresh: Option<(u32, Url)>,
    n: usize,
    want_w: i32,
}

fn attr(el: &El, k: &str) -> Option<String> {
    el.attrs.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone())
}

fn set_attr(el: &mut El, k: &str, v: &str) {
    match el.attrs.iter_mut().find(|(a, _)| a == k) {
        Some(a) => a.1 = v.to_string(),
        None => el.attrs.push((k.to_string(), v.to_string())),
    }
}

fn text_of(el: &El) -> String {
    let mut s = String::new();
    for k in el.kids.iter() {
        match k {
            Node::Text(t) => s.push_str(t),
            Node::El(e) => s.push_str(&text_of(e)),
        }
    }
    s
}

fn h3(el: &mut El, v: Value) {
    el.attrs.retain(|(k, _)| k != "data-h3");
    el.attrs.push(("data-h3".to_string(), v.to_json()));
}

fn s(v: &str) -> Value {
    Value::Str(v.to_string())
}

/// Forms by their HTML id first (a control's form="..." names one anywhere on the page).
fn scan_forms(el: &El, ann: &mut Ann) {
    if el.tag == "form" {
        let id = format!("F{}", ann.form_ids.len() + 1);
        if let Some(hid) = attr(el, "id") {
            ann.form_ids.insert(hid, id.clone());
        }
        ann.form_ids.insert(format!("#{}", ann.form_ids.len()), id);
    }
    for k in el.kids.iter() {
        if let Node::El(e) = k {
            scan_forms(e, ann);
        }
    }
}

fn walk(el: &mut El, ann: &mut Ann) {
    // what a site wrote in the engine's own markings is not the engine's: gone before marking
    el.attrs.retain(|(k, _)| k != "data-h3" && k != "data-focus" && k != "data-j" && k != "data-cv" && !k.starts_with("data-hom3"));
    let tag = el.tag.clone();
    let mut entered_form = false;
    match tag.as_str() {
        "title" if ann.title.is_empty() => ann.title = text_of(el).split_whitespace().collect::<Vec<_>>().join(" "),
        "meta" => {
            let eq = attr(el, "http-equiv").unwrap_or_default().to_ascii_lowercase();
            if eq == "refresh" {
                let c = attr(el, "content").unwrap_or_default();
                let (secs, rest) = c.split_once([';', ',']).unwrap_or((c.as_str(), ""));
                let target = rest.trim().trim_start_matches(|ch: char| ch.is_whitespace()).to_string();
                let target = match target.to_ascii_lowercase().find("url") {
                    Some(0) => target[3..].trim_start().trim_start_matches('=').trim().trim_matches(|c| c == '"' || c == '\'').to_string(),
                    _ => target,
                };
                if let (Ok(n), Ok(u)) = (secs.trim().parse::<f64>(), ann.base.join(if target.is_empty() { "" } else { &target })) {
                    if !target.is_empty() {
                        ann.refresh = Some((n.max(0.0) as u32, u));
                    }
                }
            }
        }
        "link" => {
            let rel = attr(el, "rel").unwrap_or_default().to_ascii_lowercase();
            if rel.split_whitespace().any(|r| r == "stylesheet") && !rel.contains("alternate") {
                if let Some(u) = attr(el, "href").and_then(|h| ann.base.join(&h).ok()) {
                    set_attr(el, "href", &u.page());
                    if ann.sheets.len() < MAX_SHEETS {
                        ann.sheets.push(u);
                    }
                }
            }
        }
        "style" => {
            let css: String = el.kids.iter().filter_map(|k| if let Node::Text(t) = k { Some(t.as_str()) } else { None }).collect();
            let fixed = css_urls(&css, &ann.base, &mut ann.css_images);
            el.kids = vec![Node::Text(fixed)];
        }
        "img" => {
            let src = attr(el, "srcset").and_then(|ss| pick_srcset(&ss, ann.want_w)).or_else(|| attr(el, "src")).or_else(|| attr(el, "data-src"));
            // a picture from another site declared one or two pixels across: a tracking pixel
            // (it shows nothing; fetching it tells that site who opened the page): never fetched
            let tiny = |k: &str| attr(el, k).and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok()).map(|n| n <= 2.0).unwrap_or(false);
            let pixel = tiny("width") && tiny("height");
            if let Some(u) = src.filter(|s| !s.starts_with("data:")).and_then(|s| ann.base.join(&s).ok()) {
                if pixel && u.site() != ann.base.site() {
                    el.attrs.retain(|(k, _)| k != "src" && k != "srcset" && k != "data-src");
                    ann.pixels += 1;
                } else {
                    set_attr(el, "src", &u.page());
                    ann.images.push(u);
                }
            }
            el.attrs.retain(|(k, _)| k != "srcset" && k != "sizes");
        }
        "source" => {
            el.attrs.retain(|(k, _)| k != "srcset");
        }
        "a" | "area" => {
            if let Some(href) = attr(el, "href") {
                let h = href.trim();
                if !h.starts_with('#') && !h.to_ascii_lowercase().starts_with("javascript:") {
                    match ann.base.join(h) {
                        Ok(u) => {
                            set_attr(el, "href", &u.href());
                            h3(el, json::obj(vec![("t", s("link")), ("go", s(&u.href()))]));
                        }
                        Err(_) => {
                            el.attrs.retain(|(k, _)| k != "href");
                        }
                    }
                }
            }
        }
        "form" => {
            let id = format!("F{}", ann.forms.len() + 1);
            let action = attr(el, "action").unwrap_or_default();
            let target = ann.base.join(action.trim()).unwrap_or_else(|_| ann.base.clone());
            let post = attr(el, "method").map(|m| m.eq_ignore_ascii_case("post")).unwrap_or(false);
            let multipart = attr(el, "enctype").map(|e| e.to_ascii_lowercase().contains("multipart")).unwrap_or(false);
            ann.forms.push(Form { id: id.clone(), action: target, post, multipart });
            ann.cur_form.push(id);
            entered_form = true;
        }
        "input" | "button" | "select" | "textarea" => control(el, ann),
        _ => {}
    }
    if let Some(st) = attr(el, "style") {
        if st.to_ascii_lowercase().contains("url(") {
            let fixed = css_urls(&st, &ann.base, &mut ann.css_images);
            set_attr(el, "style", &fixed);
        }
    }
    // no scripts here: they go, with what only they would use
    el.kids.retain(|k| !matches!(k, Node::El(e) if e.tag == "script" || (e.tag == "link" && attr(e, "rel").map(|r| r.contains("preload")).unwrap_or(false))));
    el.attrs.retain(|(k, _)| !k.starts_with("on"));
    if tag != "select" && tag != "textarea" {
        for k in el.kids.iter_mut() {
            if let Node::El(e) = k {
                walk(e, ann);
            }
        }
    }
    if entered_form {
        ann.cur_form.pop();
    }
}

fn control(el: &mut El, ann: &mut Ann) {
    ann.n += 1;
    let key = format!("w{}", ann.n);
    let form = match attr(el, "form") {
        Some(f) => ann.form_ids.get(&f).cloned().unwrap_or_default(),
        None => ann.cur_form.last().cloned().unwrap_or_default(),
    };
    let name = attr(el, "name").unwrap_or_default();
    let disabled = el.attrs.iter().any(|(k, _)| k == "disabled");
    let ty = attr(el, "type").unwrap_or_default().to_ascii_lowercase();
    let kind = match el.tag.as_str() {
        "input" => if ty.is_empty() { "text".to_string() } else { ty.clone() },
        "button" => if ty.is_empty() { "submit".to_string() } else { ty.clone() },
        t => t.to_string(),
    };
    if disabled {
        return;
    }
    let value = attr(el, "value").unwrap_or_default();
    match kind.as_str() {
        "hidden" => ann.controls.push(Control { key, form, name, kind, value, on: false }),
        "checkbox" | "radio" => {
            let on = el.attrs.iter().any(|(k, _)| k == "checked");
            h3(el, json::obj(vec![("t", s("toggle")), ("n", s(&key)), ("f", s(&form))]));
            ann.hidden.push(json::obj(vec![("t", s("toggle")), ("n", s(&key)), ("f", s(&form)), ("on", Value::Bool(on))]));
            let v = if value.is_empty() { "on".to_string() } else { value };
            ann.controls.push(Control { key, form, name, kind, value: v, on });
        }
        "submit" | "image" => {
            if !form.is_empty() {
                // n: what the button says, the name a tap on it goes by
                let says = if el.tag == "button" { text_of(el).trim().to_string() } else if value.is_empty() { "Submit".to_string() } else { value.clone() };
                let mut kv = vec![("t", s("button")), ("submit", s(&form)), ("n", s(&says))];
                if !name.is_empty() {
                    kv.push(("bn", s(&name)));
                    kv.push(("bv", s(&value)));
                }
                h3(el, json::obj(kv));
            }
        }
        "button" | "reset" | "file" | "color" | "range" => {}
        "select" => {
            let mut opts: Vec<Value> = Vec::new();
            let mut chosen: Option<String> = None;
            let mut first: Option<String> = None;
            collect_options(el, &mut opts, &mut chosen, &mut first);
            let v = chosen.or(first).unwrap_or_default();
            h3(el, json::obj(vec![("t", s("select")), ("n", s(&key)), ("f", s(&form)), ("o", Value::Arr(opts))]));
            ann.hidden.push(json::obj(vec![("t", s("select")), ("n", s(&key)), ("f", s(&form)), ("v", s(&v))]));
            ann.controls.push(Control { key, form, name, kind, value: v, on: false });
        }
        _ => {
            // text of every kind: text, search, email, url, tel, number, password, textarea, dates
            let v = if el.tag == "textarea" { text_of(el) } else { value };
            let mut kv = vec![("t", s("field")), ("n", s(&key)), ("f", s(&form))];
            if kind == "password" {
                kv.push(("s", s("secret")));
            }
            if kind == "number" || kind == "tel" {
                kv.push(("km", s("num")));
            }
            h3(el, json::obj(kv));
            ann.hidden.push(json::obj(vec![("t", s("field")), ("n", s(&key)), ("f", s(&form)), ("v", s(&v))]));
            ann.controls.push(Control { key, form, name, kind, value: v, on: false });
        }
    }
}

fn collect_options(el: &El, opts: &mut Vec<Value>, chosen: &mut Option<String>, first: &mut Option<String>) {
    for k in el.kids.iter() {
        if let Node::El(e) = k {
            if e.tag == "option" {
                let v = attr(e, "value").unwrap_or_else(|| text_of(e).trim().to_string());
                if first.is_none() {
                    *first = Some(v.clone());
                }
                if e.attrs.iter().any(|(a, _)| a == "selected") {
                    *chosen = Some(v.clone());
                }
                opts.push(json::obj(vec![("v", s(&v))]));
            } else {
                collect_options(e, opts, chosen, first);
            }
        }
    }
}

fn esc_text(t: &str, out: &mut String) {
    for c in t.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

/// The tree back to HTML (what the page node carries).
pub fn serialize(el: &El, out: &mut String) {
    let named = !el.tag.is_empty() && el.tag != "#root" && el.tag != "#document";
    if named {
        out.push('<');
        out.push_str(&el.tag);
        for (k, v) in el.attrs.iter() {
            if k.is_empty() || k.contains(|c: char| c == '"' || c == '<' || c == '>' || c == '=' || c.is_whitespace()) {
                continue;
            }
            out.push(' ');
            out.push_str(k);
            out.push_str("=\"");
            for c in v.chars() {
                match c {
                    '&' => out.push_str("&amp;"),
                    '"' => out.push_str("&quot;"),
                    '<' => out.push_str("&lt;"),
                    _ => out.push(c),
                }
            }
            out.push('"');
        }
        out.push('>');
        if VOID.contains(&el.tag.as_str()) {
            return;
        }
    }
    let raw = el.tag == "style";
    for k in el.kids.iter() {
        match k {
            Node::Text(t) => {
                if raw {
                    out.push_str(&t.replace("</", "<\\/"));
                } else {
                    esc_text(t, out);
                }
            }
            Node::El(e) => serialize(e, out),
        }
    }
    if named {
        out.push_str("</");
        out.push_str(&el.tag);
        out.push('>');
    }
}

fn insert_ua(root: &mut El) {
    let ua = El { tag: "style".to_string(), attrs: vec![("data-hom3".to_string(), "web".to_string())], kids: vec![Node::Text(WEB_UA.to_string())] };
    fn find_head(el: &mut El) -> Option<&mut El> {
        if el.tag == "head" {
            return Some(el);
        }
        for k in el.kids.iter_mut() {
            if let Node::El(e) = k {
                if let Some(h) = find_head(e) {
                    return Some(h);
                }
            }
        }
        None
    }
    match find_head(root) {
        Some(h) => h.kids.insert(0, Node::El(ua)),
        None => root.kids.insert(0, Node::El(ua)),
    }
}

/// What a page fetch made: the screen for the window and what the window keeps of the page.
pub struct Built {
    pub url: Url,
    pub title: String,
    pub tls: Option<crate::tls::Info>,
    pub html: String,
    pub hidden: Vec<Value>,
    pub forms: Vec<Form>,
    pub controls: Vec<Control>,
    pub refresh: Option<(u32, Url)>,
    pub status: u16,
}

pub enum Msg {
    /// the page, with its stylesheets (images follow)
    Page(Box<Built>),
    /// a plain http address with no secure version (or a password for plain http): the request,
    /// waiting for the person's yes, and why
    Insecure(Box<Want>, String),
    /// images in so far
    Images(usize),
    /// not a page: a file, waiting for the person to say save it (address, name, size)
    File(Url, String, Option<u64>, String),
    Saved(String, u64),
    Failed(String, Url),
    Note(String),
    Done,
}

#[derive(Clone)]
pub enum Want {
    /// a page to go to: `secret` when it sends a form with a password (plain http asks each
    /// time), `ok_http` when the person said yes to this request over plain http
    Nav { method: String, url: Url, body: Option<(Vec<u8>, String)>, referer: Option<Url>, secret: bool, ok_http: bool },
    Save { url: Url, name: String, referer: Option<Url> },
}

fn renderable(mime: &str) -> bool {
    mime.is_empty()
        || matches!(
            mime,
            "text/html" | "application/xhtml+xml" | "text/plain" | "image/png" | "image/jpeg" | "image/jpg" | "text/css" | "application/json" | "text/xml" | "application/xml" | "text/javascript" | "application/javascript"
        )
}

/// The file name a download goes by (Content-Disposition, else the address), made safe.
pub fn file_name(disposition: &str, u: &Url) -> String {
    let mut name = String::new();
    let low = disposition.to_ascii_lowercase();
    if let Some(i) = low.find("filename*=") {
        let v = disposition[i + 10..].split(';').next().unwrap_or("").trim();
        if let Some(p) = v.find("''") {
            name = url::pct_decode(&v[p + 2..]);
        }
    }
    if name.is_empty() {
        if let Some(i) = low.find("filename=") {
            name = disposition[i + 9..].split(';').next().unwrap_or("").trim().trim_matches('"').to_string();
        }
    }
    if name.is_empty() {
        name = url::pct_decode(u.path.rsplit('/').next().unwrap_or(""));
    }
    // no path separators or control characters; no direction controls either (a right-to-left
    // override would show "txt.exe" as "exe.txt"): they are dropped
    let clean: String = name
        .chars()
        .filter(|c| !bidi_control(*c))
        .map(|c| if c == '/' || c == '\\' || c == ':' || (c as u32) < 0x20 || c == '\u{7f}' { '_' } else { c })
        .collect::<String>()
        .trim()
        .trim_start_matches('.')
        .chars()
        .take(100)
        .collect();
    if clean.is_empty() {
        "download".to_string()
    } else {
        clean
    }
}

/// How the log names a site: a code for this boot (a keyed hash whose key is made at start and
/// never kept), so one visit's lines match up but the log does not say where the window went.
/// The names themselves while /etc/hom3os/web-log-names exists (a switch for finding faults).
pub fn site_code(host: &str) -> String {
    static KEY: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    static NAMES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *NAMES.get_or_init(|| std::path::Path::new("/etc/hom3os/web-log-names").exists()) {
        return host.to_string();
    }
    let key = KEY.get_or_init(|| crate::tls::random(32).unwrap_or_else(|_| format!("{:?}", std::time::Instant::now()).into_bytes()));
    let mut m = key.clone();
    m.extend_from_slice(host.to_ascii_lowercase().as_bytes());
    let h = crate::sha2::hash(crate::sha2::Alg::Sha256, &m);
    format!("site-{}", crate::sha2::hex(&h[..4]))
}

/// A character that changes the direction text is shown in (embeddings, overrides, isolates,
/// marks): never in a file's name.
pub fn bidi_control(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// A path in the folder for this name that is not taken ("name (2).ext", ...): a download
/// never replaces a file.
pub fn free_path(dir: &str, name: &str) -> String {
    let p = format!("{}/{}", dir.trim_end_matches('/'), name);
    if !std::path::Path::new(&p).exists() && !std::path::Path::new(&format!("{}.part", p)).exists() {
        return p;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 2..1000 {
        let q = format!("{}/{} ({}){}", dir.trim_end_matches('/'), stem, n, ext);
        if !std::path::Path::new(&q).exists() && !std::path::Path::new(&format!("{}.part", q)).exists() {
            return q;
        }
    }
    format!("{}/{}-{}", dir.trim_end_matches('/'), Web::now(), name)
}

fn page_text(r: &web::Resp) -> String {
    let mime = r.mime();
    let ct = r.header("content-type").unwrap_or("").to_string();
    let text = decode(&r.body, &ct);
    if mime.starts_with("image/") {
        format!("<html><head><title>{}</title></head><body style=\"margin:0;background:#202020\"><img src=\"{}\" style=\"max-width:100%\"></body></html>", r.url.page(), r.url.page())
    } else if mime == "text/html" || mime == "application/xhtml+xml" || (mime.is_empty() && text.trim_start().starts_with('<')) {
        text
    } else {
        let mut out = String::from("<html><body><pre style=\"white-space:pre-wrap;font-family:monospace;font-size:14px\">");
        esc_text(&text, &mut out);
        out.push_str("</pre></body></html>");
        out
    }
}

/// Fetch a page and what it needs, telling the window as it goes. Runs on its own thread.
fn load(web: &Arc<Mutex<Web>>, sid: u64, want: Want, want_w: i32, cancel: &AtomicBool, tx: &Sender<Msg>) {
    let mut w = match web.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    match want {
        Want::Save { url, name, referer } => save(&mut w, url, &name, referer, tx),
        Want::Nav { method, url, body, referer, secret, ok_http } => {
            w.page_site = url.site();
            let b = body.as_ref().map(|(b, c)| (b.as_slice(), c.as_str()));
            let r = match w.fetch_nav(&method, &url, b, referer.as_ref(), web::MAX_PAGE, secret, ok_http) {
                Ok(r) => r,
                Err(e) if e.starts_with(web::HTTP_ONLY) => {
                    let why = e[web::HTTP_ONLY.len()..].to_string();
                    let want = Want::Nav { method: method.clone(), url: url.clone(), body: body.clone(), referer: referer.clone(), secret, ok_http };
                    let _ = tx.send(Msg::Insecure(Box::new(want), why));
                    return;
                }
                Err(e) => {
                    let _ = tx.send(Msg::Failed(e, url));
                    return;
                }
            };
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            w.page_site = r.url.site();
            let mime = r.mime();
            let disp = r.header("content-disposition").unwrap_or("").to_string();
            if r.cut || disp.to_ascii_lowercase().starts_with("attachment") || !renderable(&mime) {
                let size = r.header("content-length").and_then(|l| l.trim().parse::<u64>().ok());
                let _ = tx.send(Msg::File(r.url.clone(), file_name(&disp, &r.url), size, mime));
                return;
            }
            let text = page_text(&r);
            let mut doc = crate::html::parse(&text);
            let mut base = r.url.clone();
            if let Some(b) = find_tag(&doc.root, "base").and_then(|e| attr(e, "href")).and_then(|h| r.url.join(&h).ok()) {
                base = b;
            }
            let mut ann = Ann {
                pixels: 0,
                base,
                sheets: Vec::new(),
                images: Vec::new(),
                css_images: Vec::new(),
                forms: Vec::new(),
                controls: Vec::new(),
                hidden: Vec::new(),
                form_ids: HashMap::new(),
                cur_form: Vec::new(),
                title: String::new(),
                refresh: None,
                n: 0,
                want_w,
            };
            scan_forms(&doc.root, &mut ann);
            walk(&mut doc.root, &mut ann);
            insert_ua(&mut doc.root);
            let mut html = String::with_capacity(text.len() + 4096);
            serialize(&doc.root, &mut html);
            // stylesheets (and what they import) before the page is shown: every sheet the page
            // names at once, then every sheet those import at once, taken in the page's order
            // (so the order the engine reads them in never depends on which came first)
            let mut total = 0usize;
            let mut sheets = ann.sheets.clone();
            let mut start = 0;
            while start < sheets.len().min(MAX_SHEETS + 8) {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let end = sheets.len().min(MAX_SHEETS + 8);
                // an encrypted page's parts come encrypted: an http one is asked for over https,
                // or left out (it is kept under the address the page names)
                let mut keys: Vec<String> = Vec::new();
                let mut jobs: Vec<Url> = Vec::new();
                for u in sheets[start..end].iter() {
                    let key = u.page();
                    if keys.contains(&key) || get(sid, &key).is_some() {
                        continue;
                    }
                    if let Some(at) = part_address(&r.url, u) {
                        keys.push(key);
                        jobs.push(at);
                    }
                }
                let mut came: Vec<Option<web::Resp>> = (0..jobs.len()).map(|_| None).collect();
                fetch_parts(&mut w, jobs, &r.url, crate::css::MAX_CSS_FILE, cancel, |i, res| {
                    if let Ok(sr) = res {
                        came[i] = Some(sr);
                    }
                    true
                });
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                for (key, sr) in keys.iter().zip(came) {
                    let Some(sr) = sr else { continue };
                    if sr.status < 400 {
                        let css = decode(&sr.body, sr.header("content-type").unwrap_or(""));
                        for imp in imports(&css, &sr.url) {
                            if sheets.len() < MAX_SHEETS + 8 {
                                sheets.push(imp);
                            }
                        }
                        let fixed = css_urls(&css, &sr.url, &mut ann.css_images);
                        total += fixed.len();
                        put(sid, key, fixed.into_bytes());
                    }
                }
                start = end;
            }
            // an imported sheet is its own link (the engine reads links in order)
            if sheets.len() > ann.sheets.len() {
                let extra: String = sheets[ann.sheets.len()..].iter().map(|u| format!("<link rel=\"stylesheet\" href=\"{}\">", u.page().replace('"', "%22"))).collect();
                if let Some(at) = html.find("<style data-hom3=\"web\">") {
                    html.insert_str(at, &extra);
                }
            }
            let built = Built {
                url: r.url.clone(),
                title: if ann.title.is_empty() { r.url.host.clone() } else { ann.title.clone() },
                tls: r.tls.clone(),
                html,
                hidden: ann.hidden.clone(),
                forms: ann.forms.clone(),
                controls: ann.controls.clone(),
                refresh: ann.refresh.clone(),
                status: r.status,
            };
            if tx.send(Msg::Page(Box::new(built))).is_err() {
                return;
            }
            // then the pictures, six at a time, into the page as they come (the window is told
            // at most every TELL_MS: each time it lays the page out again)
            let mut seen: Vec<String> = Vec::new();
            let mut keys: Vec<String> = Vec::new();
            let mut jobs: Vec<Url> = Vec::new();
            for u in ann.images.iter() {
                if seen.len() >= MAX_IMAGES {
                    break;
                }
                let key = u.page();
                if seen.contains(&key) || get(sid, &key).is_some() {
                    continue;
                }
                seen.push(key.clone());
                if let Some(at) = part_address(&r.url, u) {
                    keys.push(key);
                    jobs.push(at);
                }
            }
            let mut got = 0usize;
            let mut last_told = 0usize;
            let mut told_at = std::time::Instant::now();
            let mut gone = false;
            fetch_parts(&mut w, jobs, &r.url, crate::images::MAX_SOURCE_BYTES, cancel, |i, res| {
                if let Ok(ir) = res {
                    if ir.status < 400 && !ir.body.is_empty() {
                        total += ir.body.len();
                        put(sid, &keys[i], ir.body);
                        got += 1;
                    }
                }
                if got > last_told && told_at.elapsed().as_millis() >= TELL_MS {
                    last_told = got;
                    told_at = std::time::Instant::now();
                    if tx.send(Msg::Images(got)).is_err() {
                        gone = true;
                        return false;
                    }
                }
                total <= MAX_TOTAL
            });
            if gone || cancel.load(Ordering::Relaxed) {
                return;
            }
            if got > last_told {
                let _ = tx.send(Msg::Images(got));
            }
            let _ = tx.send(Msg::Done);
        }
    }
}

/// A page's parts fetched at once: up to AT_ONCE helpers (web::Web::helper), each on a thread
/// of its own with its own connections, taking the next address as it finishes one. `done` is
/// told each answer as it comes (with the address's place in `urls`); when it says false, or the
/// window stops the load, no more are asked for and the answers still on their way are not
/// waited for. The helpers' cookies, counts and kept connections come back to the window's.
fn fetch_parts(w: &mut Web, urls: Vec<Url>, referer: &Url, limit: usize, cancel: &AtomicBool, mut done: impl FnMut(usize, Result<web::Resp, String>) -> bool) {
    use std::collections::VecDeque;
    use std::sync::mpsc::RecvTimeoutError;
    enum Part {
        Got(usize, Result<web::Resp, String>),
        Back(Box<Web>),
    }
    if urls.is_empty() {
        return;
    }
    let n = AT_ONCE.min(urls.len());
    let queue = Arc::new(Mutex::new(urls.into_iter().enumerate().collect::<VecDeque<_>>()));
    let stop = Arc::new(AtomicBool::new(false));
    let (ptx, prx) = channel::<Part>();
    let mut started = 0;
    for _ in 0..n {
        let mut h = w.helper();
        let (queue, stop, ptx, referer) = (queue.clone(), stop.clone(), ptx.clone(), referer.clone());
        let spawned = std::thread::Builder::new().name("hom3-web-part".to_string()).stack_size(4 * 1024 * 1024).spawn(move || {
            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let job = match queue.lock() {
                    Ok(mut q) => q.pop_front(),
                    Err(_) => None,
                };
                let Some((i, u)) = job else { break };
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.fetch("GET", &u, None, Some(&referer), limit)))
                    .unwrap_or_else(|_| Err("The engine's reader broke on this part.".to_string()));
                if ptx.send(Part::Got(i, r)).is_err() {
                    return;
                }
            }
            let _ = ptx.send(Part::Back(Box::new(h)));
        });
        if spawned.is_ok() {
            started += 1;
        }
    }
    drop(ptx);
    if started == 0 {
        // no thread to be had: one after another on the window's own connections
        loop {
            let job = queue.lock().ok().and_then(|mut q| q.pop_front());
            let Some((i, u)) = job else { break };
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let r = w.fetch("GET", &u, None, Some(referer), limit);
            if !done(i, r) {
                return;
            }
        }
        return;
    }
    let mut back = 0;
    while back < started {
        match prx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(Part::Got(i, r)) => {
                if !stop.load(Ordering::Relaxed) && !done(i, r) {
                    stop.store(true, Ordering::Relaxed);
                }
            }
            Ok(Part::Back(h)) => {
                back += 1;
                w.adopt(*h);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if cancel.load(Ordering::Relaxed) {
            // the window has moved on: what is still on its way is left to end by itself
            stop.store(true, Ordering::Relaxed);
            return;
        }
    }
}

/// Where a page's part (a stylesheet, a picture) is asked for: as its page names it, except
/// that an encrypted page's plain http part is asked for over https (none when it has no secure
/// twin): what an encrypted page shows is never sent in the clear (mixed content).
fn part_address(page: &Url, part: &Url) -> Option<Url> {
    if page.https() && !part.https() {
        part.secure_twin()
    } else {
        Some(part.clone())
    }
}

fn find_tag<'a>(el: &'a El, tag: &str) -> Option<&'a El> {
    if el.tag == tag {
        return Some(el);
    }
    for k in el.kids.iter() {
        if let Node::El(e) = k {
            if let Some(f) = find_tag(e, tag) {
                return Some(f);
            }
        }
    }
    None
}

fn save(w: &mut Web, url: Url, name: &str, referer: Option<Url>, tx: &Sender<Msg>) {
    let dir = match DOWNLOADS.lock().ok().and_then(|g| g.clone()) {
        Some(d) => d,
        None => {
            let _ = tx.send(Msg::Failed("This window has no folder for downloads.".to_string(), url));
            return;
        }
    };
    if std::fs::create_dir_all(&dir).is_err() {
        let _ = tx.send(Msg::Failed(format!("The downloads folder ({}) cannot be made.", dir), url));
        return;
    }
    let path = free_path(&dir, name);
    let part = format!("{}.part", path);
    let mut f = match std::fs::OpenOptions::new().write(true).create_new(true).open(&part) {
        Ok(f) => f,
        Err(e) => {
            let _ = tx.send(Msg::Failed(format!("The file cannot be made: {}", e), url));
            return;
        }
    };
    let mut u = url.clone();
    let mut refr = referer;
    for _ in 0..10 {
        let r = w.exchange("GET", &u, None, refr.as_ref(), &mut Sink::File(&mut f, web::MAX_DOWNLOAD), false);
        match r {
            Ok(r) if matches!(r.status, 301 | 302 | 303 | 307 | 308) => match r.header("location").and_then(|l| u.join(l).ok()) {
                Some(next) => {
                    refr = Some(u.clone());
                    u = next;
                    let _ = f.set_len(0);
                    continue;
                }
                None => break,
            },
            Ok(r) if r.status >= 400 => {
                drop(f);
                let _ = std::fs::remove_file(&part);
                let _ = tx.send(Msg::Failed(format!("{} answered {} for the file.", u.host, r.status), url));
                return;
            }
            Ok(r) => {
                drop(f);
                if std::fs::rename(&part, &path).is_err() {
                    let _ = tx.send(Msg::Failed("The file could not be put in place.".to_string(), url));
                    return;
                }
                let _ = tx.send(Msg::Saved(path, r.saved));
                return;
            }
            Err(e) => {
                drop(f);
                let _ = std::fs::remove_file(&part);
                let _ = tx.send(Msg::Failed(e, url));
                return;
            }
        }
    }
    let _ = std::fs::remove_file(&part);
    let _ = tx.send(Msg::Failed("The file was sent round too many redirects.".to_string(), url));
}

static DOWNLOADS: Mutex<Option<String>> = Mutex::new(None);

/// A page as it was shown, kept for Back and Forward (its parts stay in the window's store).
#[derive(Clone)]
pub struct Shown {
    pub url: Url,
    pub tree: Value,
    pub scroll: i32,
    pub forms: Vec<Form>,
    pub controls: Vec<Control>,
    pub tls: Option<crate::tls::Info>,
    pub title: String,
}

/// One web window: what it shows, where it has been, and its network side.
pub struct Session {
    pub sid: u64,
    pub web: Arc<Mutex<Web>>,
    /// a request over plain http waiting for the person's yes (the notice shows it)
    pub insecure: Option<Want>,
    pub url: Option<Url>,
    pub title: String,
    pub tls: Option<crate::tls::Info>,
    /// pages behind and ahead, as they were shown
    pub back: Vec<Shown>,
    pub fwd: Vec<Shown>,
    pub rx: Option<Receiver<Msg>>,
    cancel: Arc<AtomicBool>,
    pub loading: Option<Url>,
    pub token: String,
    /// a file waiting for the person's yes: (address, name, size, type)
    pub ask: Option<(Url, String, Option<u64>, String)>,
    pub forms: Vec<Form>,
    pub controls: Vec<Control>,
    pub images: usize,
    pub refresh: Option<(u64, Url)>,
    pub status: u16,
    pub note: String,
}

impl Session {
    pub fn new(downloads: &str, token: &str) -> Session {
        if let Ok(mut g) = DOWNLOADS.lock() {
            *g = if downloads.is_empty() { None } else { Some(downloads.to_string()) };
        }
        Session {
            sid: NEXT_SID.fetch_add(1, Ordering::Relaxed),
            web: Arc::new(Mutex::new(Web::default())),
            insecure: None,
            url: None,
            title: String::new(),
            tls: None,
            back: Vec::new(),
            fwd: Vec::new(),
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            loading: None,
            token: token.to_string(),
            ask: None,
            forms: Vec::new(),
            controls: Vec::new(),
            images: 0,
            refresh: None,
            status: 0,
            note: String::new(),
        }
    }

    /// Start fetching (a page or a file) on a thread of its own.
    pub fn start(&mut self, want: Want) {
        self.stop();
        let (tx, rx) = channel::<Msg>();
        self.rx = Some(rx);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.loading = Some(match &want {
            Want::Nav { url, .. } => url.clone(),
            Want::Save { url, .. } => url.clone(),
        });
        let web = self.web.clone();
        let sid = self.sid;
        let want_w = crate::gfx::scr_w();
        let spawned = std::thread::Builder::new().name("hom3-web".to_string()).stack_size(4 * 1024 * 1024).spawn(move || {
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load(&web, sid, want, want_w, &cancel, &tx)));
            if run.is_err() {
                let _ = tx.send(Msg::Note("The page broke the engine's reader; it was stopped.".to_string()));
                let _ = tx.send(Msg::Done);
            }
        });
        if spawned.is_err() {
            self.loading = None;
            self.note = "The engine could not start a fetch.".to_string();
        }
    }

    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.rx = None;
        self.loading = None;
    }

    /// What the fetch has said since the last look.
    pub fn poll(&mut self) -> Vec<Msg> {
        let mut out = Vec::new();
        let mut ended = false;
        if let Some(rx) = self.rx.as_ref() {
            loop {
                match rx.try_recv() {
                    Ok(m) => out.push(m),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        ended = true;
                        break;
                    }
                }
            }
        }
        if ended {
            // the fetch's thread is gone (a failure ends it without Done): nothing more comes
            self.rx = None;
            self.loading = None;
        }
        out
    }

    /// The fields to send for a form, in page order (the button pressed last).
    pub fn form_data(&self, form: &str, st: &crate::view::State, bn: &Option<String>, bv: &Option<String>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for c in self.controls.iter().filter(|c| c.form == form && !c.name.is_empty()) {
            match c.kind.as_str() {
                "checkbox" | "radio" => {
                    if st.toggle(&c.key).unwrap_or(c.on) {
                        out.push((c.name.clone(), c.value.clone()));
                    }
                }
                "select" => out.push((c.name.clone(), st.select(&c.key).map(|s| s.to_string()).unwrap_or_else(|| c.value.clone()))),
                "hidden" => out.push((c.name.clone(), c.value.clone())),
                _ => out.push((c.name.clone(), st.field(&c.key).map(|s| s.to_string()).unwrap_or_else(|| c.value.clone()))),
            }
        }
        if let (Some(n), Some(v)) = (bn, bv) {
            out.push((n.clone(), v.clone()));
        }
        out
    }

    /// The person let this site open over plain http in this window (one tap; never kept).
    pub fn allow_http(&self, site: &str) {
        if let Ok(mut w) = self.web.lock() {
            if !w.http_ok.iter().any(|s| s == site) {
                w.http_ok.push(site.to_string());
            }
        }
    }

    /// A form sent: where to, how, what (and whether it holds a password).
    pub fn submit(&self, form: &str, st: &crate::view::State, bn: &Option<String>, bv: &Option<String>) -> Option<Want> {
        let f = self.forms.iter().find(|f| f.id == form)?;
        let pairs = self.form_data(form, st, bn, bv);
        let referer = self.url.clone();
        let secret = self.controls.iter().any(|c| c.form == form && c.kind == "password");
        if f.post {
            if f.multipart {
                // a boundary that is in none of the values; a name's quote and line ends escaped
                // as the HTML standard has them
                let mut boundary = format!("----hom3{:016x}", Web::now() as u64 ^ 0x5a5a_1234_9876_abcd);
                while pairs.iter().any(|(k, v)| k.contains(&boundary) || v.contains(&boundary)) {
                    boundary.push('x');
                }
                let mut body = Vec::new();
                for (k, v) in pairs.iter() {
                    let name = k.replace('"', "%22").replace('\r', "%0D").replace('\n', "%0A");
                    body.extend_from_slice(format!("--{}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n", boundary, name).as_bytes());
                    body.extend_from_slice(v.as_bytes());
                    body.extend_from_slice(b"\r\n");
                }
                body.extend_from_slice(format!("--{}--\r\n", boundary).as_bytes());
                Some(Want::Nav { method: "POST".to_string(), url: f.action.clone(), body: Some((body, format!("multipart/form-data; boundary={}", boundary))), referer, secret, ok_http: false })
            } else {
                let body = url::form_encode(&pairs).into_bytes();
                Some(Want::Nav { method: "POST".to_string(), url: f.action.clone(), body: Some((body, "application/x-www-form-urlencoded".to_string())), referer, secret, ok_http: false })
            }
        } else {
            let mut u = f.action.clone();
            u.query = Some(url::form_encode(&pairs));
            u.frag = None;
            Some(Want::Nav { method: "GET".to_string(), url: u, body: None, referer, secret, ok_http: false })
        }
    }

    /// The radio buttons that go off when this one goes on.
    pub fn radio_group(&self, key: &str) -> Vec<String> {
        match self.controls.iter().find(|c| c.key == key && c.kind == "radio") {
            Some(c) => self.controls.iter().filter(|o| o.kind == "radio" && o.form == c.form && o.name == c.name && o.key != key).map(|o| o.key.clone()).collect(),
            None => Vec::new(),
        }
    }

    /// The page shown now, for Back or Forward to return to.
    pub fn shown(&self, tree: &Value, scroll: i32) -> Option<Shown> {
        let url = self.url.clone()?;
        Some(Shown { url, tree: tree.clone(), scroll, forms: self.forms.clone(), controls: self.controls.clone(), tls: self.tls.clone(), title: self.title.clone() })
    }

    /// Back to a page shown before (or forward): it is the page now.
    pub fn restore(&mut self, s: &Shown) {
        // another page (Back, Forward): the pictures decoded for the last one go
        crate::layout::web_pictures_forget(self.sid);
        self.url = Some(s.url.clone());
        self.forms = s.forms.clone();
        self.controls = s.controls.clone();
        self.tls = s.tls.clone();
        self.title = s.title.clone();
        self.ask = None;
    }

    pub fn cookies(&self) -> usize {
        self.web.lock().map(|w| w.cookies.count()).unwrap_or(0)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
        burn(self.sid);
    }
}

/// What the person typed in the address field, as an address (a bare name gets https://).
pub fn typed(s: &str) -> Result<Url, String> {
    let t = s.trim();
    if t.is_empty() {
        return Err("Type a web address.".to_string());
    }
    if url::scheme_of(t).map(|sch| sch == "http" || sch == "https").unwrap_or(false) {
        return Url::parse(t);
    }
    if t.contains(char::is_whitespace) || !t.contains('.') && !t.starts_with("localhost") {
        return Err(format!("\"{}\" is not a web address (the window does not search; type example.org).", t));
    }
    Url::parse(&format!("https://{}", t))
}

/// The screen the window shows for a page: the bar's facts and the page node.
pub fn screen(b: &Built, sid: u64, gen: u64) -> Value {
    let page = json::obj(vec![
        ("t", s("page")),
        ("html", s(&b.html)),
        ("static", Value::Arr(vec![Value::Arr(vec![s("@web"), s(&sid.to_string())])])),
        ("gen", Value::Int(gen as i64)),
        ("c", Value::Arr(b.hidden.clone())),
    ]);
    // white paper unless the page says otherwise (its own colour is drawn over this)
    let st = json::obj(vec![("bg", s("#ffffff")), ("fg", s("#000000"))]);
    json::obj(vec![("t", s("screen")), ("x", s(&b.title)), ("st", st), ("c", Value::Arr(vec![page]))])
}

/// A message in the window (an error, a file to save, a file saved) with its buttons.
pub fn notice(title: &str, lines: &[String], buttons: &[(&str, &str)]) -> Value {
    let mut kids: Vec<Value> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        kids.push(json::obj(vec![("t", s("text")), ("x", s(l)), ("s", s(if i == 0 { "title" } else { "sub" }))]));
    }
    let mut row: Vec<Value> = Vec::new();
    for (label, go) in buttons.iter() {
        row.push(json::obj(vec![("t", s("button")), ("x", s(label)), ("go", s(go)), ("s", s(if row.is_empty() { "primary" } else { "" }))]));
    }
    kids.push(json::obj(vec![("t", s("row")), ("c", Value::Arr(row))]));
    let card = json::obj(vec![("t", s("card")), ("c", Value::Arr(kids))]);
    json::obj(vec![("t", s("screen")), ("x", s(title)), ("c", Value::Arr(vec![card]))])
}
