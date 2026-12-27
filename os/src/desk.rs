//! DESK: the HOM3 app's screens, drawn natively on the panel. No
//! browser: the app's device module (hom3os_ui.py, mounted by hom3os_shell)
//! answers GET/POST /ui/<screen> with a small JSON view tree; this module
//! fetches it over loopback on its own kernel thread, parses it into a node
//! arena, lays it out and draws it with the UI engine's fonts and theme, and
//! turns taps into navigation (go), form posts (post), field edits (its own
//! on-screen keyboard), toggles and selects. Dragging scrolls.
//!
//! Tree (short keys keep responses small):
//!   {"t": type, "x": text, "s": style, "c": [children],
//!    "go": "/ui/..", "post": "/ui/..", "d": {..},          actions
//!    "n": name, "v": value, "ph": placeholder, "on": bool,  form controls
//!    "o": [options], "w": weight, "h": height, "p": percent,
//!    "sub": subtitle, "r": right-hand text}
//! Root: {"t":"screen","x":title,"nav":[{"x":..,"go":..}],"c":[..],
//!        "refresh":seconds,"at":"/ui/canonical-path"}
//! Types: screen column row card text kv list item table tr button field
//!        toggle select divider spacer badge progress image
//! Styles: h1 h2 sub muted accent warn ok bad mono head primary secret

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::draw::{Canvas, Rect};
use crate::font::{self, Font};
use crate::ui::Theme;
use crate::{net, sched};

// ------------------------------------------------------------------ memory
/// Kernel-only scratch for the desk, outside .bss (see proc.rs memory map).
pub const DESK_BASE: usize = 0xAD00_0000;
const RESP_MAX: usize = 1024 * 1024; // HTTP response
const TEXT_MAX: usize = 1024 * 1024; // decoded strings
const TEXT_BASE: usize = DESK_BASE + RESP_MAX;
const NODE_BASE: usize = TEXT_BASE + TEXT_MAX;
const MAX_NODES: usize = 8192;

const NONE: u16 = u16::MAX;
const PATH_MAX: usize = 200;
const BODY_MAX: usize = 16 * 1024;
const MAX_HITS: usize = 256;
const MAX_EDITS: usize = 32;
const EDIT_MAX: usize = 160;
const HIST: usize = 8;
const MAX_LINES: usize = 48;
const MSG_MAX: usize = 320;
const APP_PORT: u16 = 8000;

#[derive(Clone, Copy)]
struct Span {
    off: u32,
    len: u32,
}

const NOSPAN: Span = Span { off: 0, len: 0 };

/// One element of the view tree. Integer fields only, so any bit pattern in
/// the (uninitialized) arena is a valid value.
#[derive(Clone, Copy)]
struct Node {
    kind: u8,
    style: u8,
    on: u8,
    first: u16,
    last: u16,
    next: u16,
    x: Span,
    sub: Span,
    right: Span,
    go: Span,
    post: Span,
    data: Span,
    name: Span,
    value: Span,
    ph: Span,
    w: u16,
    num: i32,
}

const EMPTY: Node = Node {
    kind: 0,
    style: 0,
    on: 0,
    first: NONE,
    last: NONE,
    next: NONE,
    x: NOSPAN,
    sub: NOSPAN,
    right: NOSPAN,
    go: NOSPAN,
    post: NOSPAN,
    data: NOSPAN,
    name: NOSPAN,
    value: NOSPAN,
    ph: NOSPAN,
    w: 0,
    num: -1,
};

// kinds
const K_SCREEN: u8 = 1;
const K_COLUMN: u8 = 2;
const K_ROW: u8 = 3;
const K_CARD: u8 = 4;
const K_TEXT: u8 = 5;
const K_KV: u8 = 6;
const K_LIST: u8 = 7;
const K_ITEM: u8 = 8;
const K_TABLE: u8 = 9;
const K_TR: u8 = 10;
const K_BUTTON: u8 = 11;
const K_FIELD: u8 = 12;
const K_TOGGLE: u8 = 13;
const K_SELECT: u8 = 14;
const K_OPTION: u8 = 15;
const K_DIVIDER: u8 = 16;
const K_SPACER: u8 = 17;
const K_BADGE: u8 = 18;
const K_PROGRESS: u8 = 19;
const K_IMAGE: u8 = 20;
const K_NAVBAR: u8 = 21;
const K_CHIP: u8 = 22;

// styles
const S_H1: u8 = 1;
const S_H2: u8 = 2;
const S_SUB: u8 = 3;
const S_MUTED: u8 = 4;
const S_ACCENT: u8 = 5;
const S_WARN: u8 = 6;
const S_OK: u8 = 7;
const S_BAD: u8 = 8;
const S_MONO: u8 = 9;
const S_HEAD: u8 = 10;
const S_PRIMARY: u8 = 11;
const S_SECRET: u8 = 12;

// hit kinds
const H_GO: u8 = 1;
const H_POST: u8 = 2;
const H_FIELD: u8 = 3;
const H_TOGGLE: u8 = 4;
const H_SELECT: u8 = 5;
const H_CHIP: u8 = 6;
const H_BACK: u8 = 7;
const H_RETRY: u8 = 8;
const H_KEY: u8 = 9;

// keyboard codes beyond ASCII
const KEY_SHIFT: u16 = 0x100;
const KEY_SYM: u16 = 0x101;
const KEY_DEL: u16 = 0x102;
const KEY_DONE: u16 = 0x103;

const KB_ABC: [&[u8]; 4] = [b"1234567890", b"qwertyuiop", b"asdfghjkl", b"zxcvbnm"];
const KB_SYM: [&[u8]; 4] = [b"1234567890", b"!@#$%&*()-", b"_=+:;'\",.?", b"/\\<>[]{}~|"];

fn kind_of(s: &[u8]) -> u8 {
    match s {
        b"screen" => K_SCREEN,
        b"column" | b"col" | b"stack" => K_COLUMN,
        b"row" => K_ROW,
        b"card" => K_CARD,
        b"text" | b"p" => K_TEXT,
        b"kv" => K_KV,
        b"list" => K_LIST,
        b"item" => K_ITEM,
        b"table" => K_TABLE,
        b"tr" => K_TR,
        b"button" | b"btn" => K_BUTTON,
        b"field" | b"input" => K_FIELD,
        b"toggle" => K_TOGGLE,
        b"select" => K_SELECT,
        b"option" => K_OPTION,
        b"divider" | b"hr" => K_DIVIDER,
        b"spacer" => K_SPACER,
        b"badge" => K_BADGE,
        b"progress" => K_PROGRESS,
        b"image" | b"img" => K_IMAGE,
        b"chip" => K_CHIP,
        _ => 0,
    }
}

fn style_of(s: &[u8]) -> u8 {
    match s {
        b"h1" => S_H1,
        b"h2" => S_H2,
        b"sub" | b"small" => S_SUB,
        b"muted" | b"dim" => S_MUTED,
        b"accent" => S_ACCENT,
        b"warn" => S_WARN,
        b"ok" | b"good" => S_OK,
        b"bad" | b"error" | b"danger" => S_BAD,
        b"mono" => S_MONO,
        b"head" => S_HEAD,
        b"primary" => S_PRIMARY,
        b"secret" | b"password" => S_SECRET,
        _ => 0,
    }
}

// ------------------------------------------------------------------ state
#[derive(Clone, Copy)]
struct Hit {
    r: Rect,
    what: u8,
    node: u16,
}

const NOHIT: Hit = Hit { r: Rect { x: 0, y: 0, w: 0, h: 0 }, what: 0, node: NONE };

/// Where a desk tab was: its screen, back history and scroll.
#[derive(Clone, Copy)]
struct View {
    path: [u8; PATH_MAX],
    plen: usize,
    hist: [[u8; PATH_MAX]; HIST],
    hlen: [usize; HIST],
    nhist: usize,
    scroll: i64,
}

const NOVIEW: View = View { path: [0; PATH_MAX], plen: 0, hist: [[0; PATH_MAX]; HIST], hlen: [0; HIST], nhist: 0, scroll: 0 };
const VIEWS: usize = 2;

#[derive(Clone, Copy)]
struct Edit {
    node: u16,
    len: u16,
    buf: [u8; EDIT_MAX],
}

const NOEDIT: Edit = Edit { node: NONE, len: 0, buf: [0; EDIT_MAX] };

struct State {
    started: bool,
    view: usize,
    views: [View; VIEWS],
    text_len: usize,
    nnodes: usize,
    root: u16,
    navbar: u16,
    path: [u8; PATH_MAX],
    plen: usize,
    at: [u8; PATH_MAX],
    at_len: usize,
    hist: [[u8; PATH_MAX]; HIST],
    hlen: [usize; HIST],
    nhist: usize,
    scroll: i64,
    content_h: usize,
    view_h: usize,
    pad: usize,
    hits: [Hit; MAX_HITS],
    nhits: usize,
    edits: [Edit; MAX_EDITS],
    nedits: usize,
    editing: u16,
    ebuf: [u8; EDIT_MAX],
    elen: usize,
    shift: bool,
    sym: bool,
    press: bool,
    px: usize,
    py: usize,
    pscroll: i64,
    dragged: bool,
    refresh_s: u64,
    last_ok: u64,
    failed: bool,
    reload_pending: bool,
    msg: [u8; MSG_MAX],
    mlen: usize,
}

static mut STATE: State = State {
    started: false,
    view: 0,
    views: [NOVIEW; VIEWS],
    text_len: 0,
    nnodes: 0,
    root: NONE,
    navbar: NONE,
    path: [0; PATH_MAX],
    plen: 0,
    at: [0; PATH_MAX],
    at_len: 0,
    hist: [[0; PATH_MAX]; HIST],
    hlen: [0; HIST],
    nhist: 0,
    scroll: 0,
    content_h: 0,
    view_h: 0,
    pad: 20,
    hits: [NOHIT; MAX_HITS],
    nhits: 0,
    edits: [NOEDIT; MAX_EDITS],
    nedits: 0,
    editing: NONE,
    ebuf: [0; EDIT_MAX],
    elen: 0,
    shift: false,
    sym: false,
    press: false,
    px: 0,
    py: 0,
    pscroll: 0,
    dragged: false,
    refresh_s: 0,
    last_ok: 0,
    failed: false,
    reload_pending: false,
    msg: [0; MSG_MAX],
    mlen: 0,
};

fn st() -> &'static mut State {
    unsafe { &mut *core::ptr::addr_of_mut!(STATE) }
}

fn nodes() -> &'static mut [Node; MAX_NODES] {
    unsafe { &mut *(NODE_BASE as *mut [Node; MAX_NODES]) }
}

fn tpush(c: u8) {
    let s = st();
    if s.text_len < TEXT_MAX {
        unsafe { *((TEXT_BASE + s.text_len) as *mut u8) = c };
        s.text_len += 1;
    }
}

fn span_from(start: usize) -> Span {
    Span { off: start as u32, len: (st().text_len - start) as u32 }
}

fn tslice(sp: Span) -> &'static [u8] {
    let o = (sp.off as usize).min(TEXT_MAX);
    let n = (sp.len as usize).min(TEXT_MAX - o);
    unsafe { core::slice::from_raw_parts((TEXT_BASE + o) as *const u8, n) }
}

fn alloc(kind: u8) -> u16 {
    let s = st();
    if s.nnodes >= MAX_NODES {
        return NONE;
    }
    let id = s.nnodes;
    s.nnodes += 1;
    let mut n = EMPTY;
    n.kind = kind;
    nodes()[id] = n;
    id as u16
}

fn link(parent: u16, child: u16) {
    if parent == NONE || child == NONE {
        return;
    }
    let p = parent as usize;
    let last = nodes()[p].last;
    if last == NONE {
        nodes()[p].first = child;
    } else {
        nodes()[last as usize].next = child;
    }
    nodes()[p].last = child;
}

fn msg_clear() {
    st().mlen = 0;
}

fn msg_add(b: &[u8]) {
    let s = st();
    for &c in b {
        if s.mlen >= MSG_MAX {
            return;
        }
        s.msg[s.mlen] = if (0x20..0x7F).contains(&c) { c } else { b' ' };
        s.mlen += 1;
    }
}

fn set_at(p: &[u8]) {
    let s = st();
    let n = p.len().min(PATH_MAX);
    s.at[..n].copy_from_slice(&p[..n]);
    s.at_len = n;
}

fn parse_int(s: &[u8]) -> i64 {
    let mut i = 0;
    let mut neg = false;
    if i < s.len() && s[i] == b'-' {
        neg = true;
        i += 1;
    }
    let mut v: i64 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((s[i] - b'0') as i64);
        i += 1;
    }
    if neg {
        -v
    } else {
        v
    }
}

fn fmt_u(mut v: u64, out: &mut [u8; 20]) -> usize {
    let mut tmp = [0u8; 20];
    let mut n = 0;
    if v == 0 {
        out[0] = b'0';
        return 1;
    }
    while v > 0 && n < 20 {
        tmp[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    for i in 0..n {
        out[i] = tmp[n - 1 - i];
    }
    n
}

/// Unicode the fonts lack, folded to ASCII (the fonts cover 0x20..0x7E).
fn fold(cp: u32) {
    if (0x20..0x7F).contains(&cp) {
        tpush(cp as u8);
        return;
    }
    let s: &str = match cp {
        0x0A => "\n",
        0x09 => " ",
        0xA0 | 0x2002..=0x200B | 0x202F => " ",
        0x2010..=0x2015 | 0x2212 => "-",
        0x2018 | 0x2019 | 0x201A | 0x2032 | 0xB4 => "'",
        0x201C | 0x201D | 0x201E | 0x2033 => "\"",
        0x2026 => "...",
        0x2022 | 0xB7 | 0x25CF | 0x25E6 | 0x2023 => "*",
        0x2192 => "->",
        0x2190 => "<-",
        0x2191 => "^",
        0x2193 => "v",
        0x2713 | 0x2714 | 0x2705 => "ok",
        0x2717 | 0x2718 | 0x274C | 0xD7 => "x",
        0xF7 => "/",
        0x20AC => "EUR",
        0xA3 => "GBP",
        0xA5 => "JPY",
        0x20BF => "BTC",
        0xA2 => "c",
        0xB0 => "deg",
        0xA9 => "(c)",
        0xAE => "(R)",
        0x2122 => "TM",
        0xBD => "1/2",
        0xBC => "1/4",
        0xBE => "3/4",
        0xC0..=0xC5 => "A",
        0xC7 => "C",
        0xC8..=0xCB => "E",
        0xCC..=0xCF => "I",
        0xD1 => "N",
        0xD2..=0xD6 | 0xD8 => "O",
        0xD9..=0xDC => "U",
        0xDD => "Y",
        0xDF => "ss",
        0xE0..=0xE5 => "a",
        0xE7 => "c",
        0xE8..=0xEB => "e",
        0xEC..=0xEF => "i",
        0xF1 => "n",
        0xF2..=0xF6 | 0xF8 => "o",
        0xF9..=0xFC => "u",
        0xFD | 0xFF => "y",
        0xFE0F | 0x200D => "",
        _ => "?",
    };
    for &c in s.as_bytes() {
        tpush(c);
    }
}

// ------------------------------------------------------------------ JSON
struct P<'a> {
    b: &'a [u8],
    i: usize,
    ok: bool,
}

impl<'a> P<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() {
            match self.b[self.i] {
                b' ' | b'\n' | b'\r' | b'\t' => self.i += 1,
                _ => break,
            }
        }
    }

    fn peek(&mut self) -> u8 {
        self.ws();
        if self.i < self.b.len() {
            self.b[self.i]
        } else {
            0
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == c {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn hex4(&mut self) -> u32 {
        let mut v = 0u32;
        for _ in 0..4 {
            if self.i >= self.b.len() {
                self.ok = false;
                return 0;
            }
            let c = self.b[self.i];
            self.i += 1;
            let d = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => {
                    self.ok = false;
                    return 0;
                }
            };
            v = v * 16 + d as u32;
        }
        v
    }

    /// A string, decoded (escapes; UTF-8 folded to ASCII) into the text arena.
    fn string(&mut self) -> Span {
        if !self.eat(b'"') {
            self.ok = false;
            return NOSPAN;
        }
        let start = st().text_len;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'"' {
                return span_from(start);
            }
            if c == b'\\' {
                if self.i >= self.b.len() {
                    break;
                }
                let e = self.b[self.i];
                self.i += 1;
                match e {
                    b'n' => tpush(b'\n'),
                    b't' => tpush(b' '),
                    b'r' | b'b' | b'f' => {}
                    b'u' => {
                        let cp = self.hex4();
                        if (0xD800..0xDC00).contains(&cp) {
                            if self.i + 6 <= self.b.len() && self.b[self.i] == b'\\' && self.b[self.i + 1] == b'u' {
                                self.i += 2;
                                let _ = self.hex4();
                            }
                            fold(0xFFFD);
                        } else {
                            fold(cp);
                        }
                    }
                    other => tpush(other),
                }
                continue;
            }
            if c < 0x80 {
                tpush(c);
                continue;
            }
            let (extra, init) = if c >= 0xF0 {
                (3, (c & 0x07) as u32)
            } else if c >= 0xE0 {
                (2, (c & 0x0F) as u32)
            } else if c >= 0xC0 {
                (1, (c & 0x1F) as u32)
            } else {
                (0, 0xFFFD)
            };
            let mut cp = init;
            for _ in 0..extra {
                if self.i < self.b.len() && self.b[self.i] & 0xC0 == 0x80 {
                    cp = (cp << 6) | (self.b[self.i] & 0x3F) as u32;
                    self.i += 1;
                }
            }
            fold(cp);
        }
        self.ok = false;
        span_from(start)
    }

    fn key(&mut self, out: &mut [u8; 12]) -> usize {
        if !self.eat(b'"') {
            self.ok = false;
            return 0;
        }
        let mut n = 0;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'"' {
                return n;
            }
            if c == b'\\' {
                self.i += 1;
                continue;
            }
            if n < out.len() {
                out[n] = c;
                n += 1;
            }
        }
        self.ok = false;
        n
    }

    fn skip_string(&mut self) {
        self.i += 1; // the opening quote
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'\\' {
                self.i += 1;
                continue;
            }
            if c == b'"' {
                return;
            }
        }
        self.ok = false;
    }

    fn skip(&mut self) {
        match self.peek() {
            b'"' => self.skip_string(),
            b'{' => {
                self.i += 1;
                if self.eat(b'}') {
                    return;
                }
                loop {
                    if self.peek() != b'"' {
                        self.ok = false;
                        return;
                    }
                    self.skip_string();
                    if !self.eat(b':') {
                        self.ok = false;
                        return;
                    }
                    self.skip();
                    if !self.ok {
                        return;
                    }
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b'}') {
                        return;
                    }
                    self.ok = false;
                    return;
                }
            }
            b'[' => {
                self.i += 1;
                if self.eat(b']') {
                    return;
                }
                loop {
                    self.skip();
                    if !self.ok {
                        return;
                    }
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b']') {
                        return;
                    }
                    self.ok = false;
                    return;
                }
            }
            0 => self.ok = false,
            _ => {
                let s = self.i;
                while self.i < self.b.len() {
                    match self.b[self.i] {
                        b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t' => break,
                        _ => self.i += 1,
                    }
                }
                if self.i == s {
                    self.ok = false;
                }
            }
        }
    }

    /// Any value copied verbatim (as JSON text) into the text arena.
    fn raw(&mut self) -> Span {
        self.ws();
        let s = self.i;
        self.skip();
        let e = self.i.min(self.b.len());
        let start = st().text_len;
        for k in s..e {
            tpush(self.b[k]);
        }
        span_from(start)
    }

    /// A string, or a scalar shown as text (numbers, true/false, null).
    fn strish(&mut self) -> Span {
        match self.peek() {
            b'"' => self.string(),
            b'{' | b'[' => {
                self.skip();
                NOSPAN
            }
            _ => {
                let sp = self.raw();
                if tslice(sp) == b"null" {
                    NOSPAN
                } else {
                    sp
                }
            }
        }
    }

    fn int(&mut self) -> i64 {
        let sp = self.strish();
        parse_int(tslice(sp))
    }

    fn boolv(&mut self) -> bool {
        let sp = self.strish();
        let s = tslice(sp);
        !(s.is_empty() || s == b"false" || s == b"0" || s == b"off" || s == b"no")
    }

    fn node(&mut self, depth: usize, default_kind: u8) -> u16 {
        if depth > 24 || !self.eat(b'{') {
            self.ok = false;
            return NONE;
        }
        let id = alloc(default_kind);
        if id == NONE {
            self.ok = false;
            return NONE;
        }
        let ix = id as usize;
        if self.eat(b'}') {
            return id;
        }
        loop {
            let mut kb = [0u8; 12];
            let kl = self.key(&mut kb);
            if !self.ok || !self.eat(b':') {
                self.ok = false;
                return id;
            }
            match &kb[..kl] {
                b"t" => {
                    let sp = self.string();
                    let k = kind_of(tslice(sp));
                    if k != 0 {
                        nodes()[ix].kind = k;
                    }
                }
                b"x" | b"label" | b"title" | b"text" => {
                    let sp = self.strish();
                    nodes()[ix].x = sp;
                }
                b"s" | b"style" => {
                    let sp = self.string();
                    nodes()[ix].style = style_of(tslice(sp));
                }
                b"c" => self.children(id, depth),
                b"nav" => {
                    let nb = self.navbar(depth);
                    if nb != NONE {
                        st().navbar = nb;
                    }
                }
                b"o" => self.options(id, depth),
                b"go" => {
                    let sp = self.string();
                    nodes()[ix].go = sp;
                }
                b"post" => {
                    let sp = self.string();
                    nodes()[ix].post = sp;
                }
                b"d" => {
                    let sp = self.raw();
                    nodes()[ix].data = sp;
                }
                b"n" | b"name" => {
                    let sp = self.string();
                    nodes()[ix].name = sp;
                }
                b"v" | b"value" => {
                    let sp = self.strish();
                    nodes()[ix].value = sp;
                }
                b"ph" => {
                    let sp = self.strish();
                    nodes()[ix].ph = sp;
                }
                b"sub" => {
                    let sp = self.strish();
                    nodes()[ix].sub = sp;
                }
                b"r" | b"right" => {
                    let sp = self.strish();
                    nodes()[ix].right = sp;
                }
                b"on" => {
                    let b = self.boolv();
                    nodes()[ix].on = b as u8;
                }
                b"w" => {
                    let v = self.int();
                    nodes()[ix].w = v.clamp(0, 1000) as u16;
                }
                b"h" | b"p" => {
                    let v = self.int();
                    nodes()[ix].num = v.clamp(-1_000_000, 1_000_000) as i32;
                }
                b"refresh" => {
                    let v = self.int();
                    st().refresh_s = v.max(0) as u64;
                }
                b"at" => {
                    let sp = self.string();
                    set_at(tslice(sp));
                }
                _ => self.skip(),
            }
            if !self.ok {
                return id;
            }
            if self.eat(b',') {
                continue;
            }
            if self.eat(b'}') {
                return id;
            }
            self.ok = false;
            return id;
        }
    }

    fn children(&mut self, parent: u16, depth: usize) {
        if !self.eat(b'[') {
            self.skip();
            return;
        }
        if self.eat(b']') {
            return;
        }
        loop {
            let c = match self.peek() {
                b'{' => self.node(depth + 1, K_COLUMN),
                b'"' => {
                    let sp = self.string();
                    let id = alloc(K_TEXT);
                    if id != NONE {
                        nodes()[id as usize].x = sp;
                    }
                    id
                }
                _ => {
                    self.skip();
                    NONE
                }
            };
            link(parent, c);
            if !self.ok {
                return;
            }
            if self.eat(b',') {
                continue;
            }
            if self.eat(b']') {
                return;
            }
            self.ok = false;
            return;
        }
    }

    fn options(&mut self, parent: u16, depth: usize) {
        if !self.eat(b'[') {
            self.skip();
            return;
        }
        if self.eat(b']') {
            return;
        }
        loop {
            let c = if self.peek() == b'{' {
                self.node(depth + 1, K_OPTION)
            } else {
                let sp = self.strish();
                let id = alloc(K_OPTION);
                if id != NONE {
                    nodes()[id as usize].x = sp;
                    nodes()[id as usize].value = sp;
                }
                id
            };
            if c != NONE {
                nodes()[c as usize].kind = K_OPTION;
                link(parent, c);
            }
            if !self.ok {
                return;
            }
            if self.eat(b',') {
                continue;
            }
            if self.eat(b']') {
                return;
            }
            self.ok = false;
            return;
        }
    }

    fn navbar(&mut self, depth: usize) -> u16 {
        let bar = alloc(K_NAVBAR);
        if !self.eat(b'[') {
            self.skip();
            return bar;
        }
        if self.eat(b']') {
            return bar;
        }
        loop {
            let c = if self.peek() == b'{' {
                self.node(depth + 1, K_CHIP)
            } else {
                self.skip();
                NONE
            };
            if c != NONE {
                nodes()[c as usize].kind = K_CHIP;
                link(bar, c);
            }
            if !self.ok {
                return bar;
            }
            if self.eat(b',') {
                continue;
            }
            if self.eat(b']') {
                return bar;
            }
            self.ok = false;
            return bar;
        }
    }
}

// ------------------------------------------------------------------ fetching
const F_IDLE: u8 = 0;
const F_PENDING: u8 = 1;
const F_BUSY: u8 = 2;
const F_DONE: u8 = 3;

static mut FSTATE: u8 = F_IDLE;
static mut REQ_POST: u8 = 0;
static mut REQ_PATH: [u8; PATH_MAX] = [0; PATH_MAX];
static mut REQ_PLEN: usize = 0;
static mut REQ_BODY: [u8; BODY_MAX] = [0; BODY_MAX];
static mut REQ_BLEN: usize = 0;
static mut F_OK: u8 = 0;
static mut F_KEEP: u8 = 0;
static mut F_VIEW: usize = 0;
static mut F_OFF: usize = 0;
static mut F_LEN: usize = 0;
static mut F_STATUS: u16 = 0;
static mut F_ERR: &'static str = "";

fn rd<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}

fn wr<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

fn fstate() -> u8 {
    rd(core::ptr::addr_of!(FSTATE))
}

fn set_fstate(v: u8) {
    wr(core::ptr::addr_of_mut!(FSTATE), v);
}

fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || hay.len() < needle.len() {
        return false;
    }
    for i in 0..=hay.len() - needle.len() {
        let mut ok = true;
        for k in 0..needle.len() {
            if hay[i + k].to_ascii_lowercase() != needle[k] {
                ok = false;
                break;
            }
        }
        if ok {
            return true;
        }
    }
    false
}

/// Undo chunked transfer encoding in place; returns the body length.
fn dechunk(b: &mut [u8]) -> usize {
    let n = b.len();
    let mut r = 0;
    let mut w = 0;
    loop {
        let mut size = 0usize;
        let mut any = false;
        while r < n {
            let c = b[r];
            let v = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => break,
            };
            size = size.saturating_mul(16).saturating_add(v as usize);
            any = true;
            r += 1;
        }
        while r < n && b[r] != b'\n' {
            r += 1;
        }
        r += 1;
        if !any || size == 0 || r >= n {
            break;
        }
        let take = size.min(n - r);
        b.copy_within(r..r + take, w);
        w += take;
        r += take;
        while r < n && (b[r] == b'\r' || b[r] == b'\n') {
            r += 1;
        }
    }
    w
}

/// Status line, header end, chunked bodies: (body offset, body length, status).
fn split_http(buf: &mut [u8], n: usize) -> Result<(usize, usize, u16), &'static str> {
    let n = n.min(buf.len());
    if n < 12 || &buf[..5] != b"HTTP/" {
        return Err("not an HTTP response");
    }
    let mut i = 5;
    while i < n && buf[i] != b' ' {
        i += 1;
    }
    let status = parse_int(&buf[(i + 1).min(n)..(i + 4).min(n)]) as u16;
    let mut he = 0;
    let mut k = 0;
    while k + 4 <= n {
        if &buf[k..k + 4] == b"\r\n\r\n" {
            he = k + 4;
            break;
        }
        k += 1;
    }
    if he == 0 {
        return Err("incomplete response from the app");
    }
    let chunked = contains_ci(&buf[..he], b"transfer-encoding: chunked");
    let len = if chunked { dechunk(&mut buf[he..n]) } else { n - he };
    Ok((he, len, status))
}

// The sky for HOM3OS's own screensaver (stars.rs): the app's GET /ui/sky.
static mut SKY_BUF: [u8; 65536] = [0; 65536];

extern "C" fn fetch_thread() {
    let mut sky_next: u64 = 20_000; // first ask 20 s after start: the app loads first
    loop {
        if fstate() == F_PENDING {
            set_fstate(F_BUSY);
            let post = rd(core::ptr::addr_of!(REQ_POST)) != 0;
            let plen = rd(core::ptr::addr_of!(REQ_PLEN)).min(PATH_MAX);
            let blen = rd(core::ptr::addr_of!(REQ_BLEN)).min(BODY_MAX);
            let path = unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(REQ_PATH) as *const u8, plen) };
            let body = unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(REQ_BODY) as *const u8, if post { blen } else { 0 }) };
            let out = unsafe { core::slice::from_raw_parts_mut(DESK_BASE as *mut u8, RESP_MAX) };
            let r = match net::http_request(APP_PORT, post, path, body, out, 30_000) {
                Ok(got) => split_http(out, got),
                Err(e) => Err(e),
            };
            match r {
                Ok((off, len, status)) => {
                    wr(core::ptr::addr_of_mut!(F_OFF), off);
                    wr(core::ptr::addr_of_mut!(F_LEN), len);
                    wr(core::ptr::addr_of_mut!(F_STATUS), status);
                    wr(core::ptr::addr_of_mut!(F_OK), 1);
                }
                Err(e) => {
                    wr(core::ptr::addr_of_mut!(F_ERR), e);
                    wr(core::ptr::addr_of_mut!(F_OK), 0);
                }
            }
            set_fstate(F_DONE);
        }
        // the sky (positions only, no session needed), every two minutes; again
        // in 15 s while the app does not answer yet. Never the DESK's own state.
        // Not while HOM3 Linux is starting: the first sky makes the app read
        // 150 MB from the card (numpy, the ephemeris), which is what its start
        // then waits behind.
        let now = crate::time::uptime_ms_raw();
        if now >= sky_next && !crate::hv::starting() {
            sky_next = now + 15_000;
            let buf = unsafe { &mut *core::ptr::addr_of_mut!(SKY_BUF) };
            if let Ok(got) = net::http_request(APP_PORT, false, b"/ui/sky", &[], buf, 10_000) {
                if let Ok((off, len, status)) = split_http(buf, got) {
                    if status == 200 && off + len <= buf.len() {
                        crate::stars::take_sky(&buf[off..off + len]);
                        sky_next = now + crate::stars::REFRESH_MS;
                    }
                }
            }
        }
        sched::sleep_ms(15);
    }
}

fn request(path: &[u8], post: bool, keep: bool) -> bool {
    if fstate() != F_IDLE || path.is_empty() || path.len() > PATH_MAX || INSTEAD.load(Ordering::Acquire) != PAGES {
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(path.as_ptr(), core::ptr::addr_of_mut!(REQ_PATH) as *mut u8, path.len());
    }
    wr(core::ptr::addr_of_mut!(REQ_PLEN), path.len());
    wr(core::ptr::addr_of_mut!(REQ_POST), post as u8);
    wr(core::ptr::addr_of_mut!(F_KEEP), keep as u8);
    wr(core::ptr::addr_of_mut!(F_VIEW), st().view);
    st().reload_pending = false; // this request is the reload
    msg_clear();
    msg_add(b"loading ");
    msg_add(path);
    st().failed = false;
    set_fstate(F_PENDING);
    true
}

/// Writer for POST bodies, straight into the request buffer.
struct W {
    n: usize,
    over: bool,
}

impl W {
    fn b(&mut self, c: u8) {
        if self.n < BODY_MAX {
            unsafe { *(core::ptr::addr_of_mut!(REQ_BODY) as *mut u8).add(self.n) = c };
            self.n += 1;
        } else {
            self.over = true;
        }
    }

    fn s(&mut self, s: &[u8]) {
        for &c in s {
            self.b(c);
        }
    }

    fn qs(&mut self, s: &[u8]) {
        self.b(b'"');
        for &c in s {
            match c {
                b'"' => self.s(b"\\\""),
                b'\\' => self.s(b"\\\\"),
                b'\n' => self.s(b"\\n"),
                c if c < 0x20 => {}
                c => self.b(c),
            }
        }
        self.b(b'"');
    }
}

fn field_text(id: u16) -> &'static [u8] {
    let s = st();
    for i in 0..s.nedits {
        if s.edits[i].node == id {
            let len = (s.edits[i].len as usize).min(EDIT_MAX);
            return unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(STATE.edits[i].buf) as *const u8, len) };
        }
    }
    tslice(nodes()[id as usize].value)
}

fn select_current(id: u16) -> u16 {
    let n = nodes()[id as usize];
    let mut k = n.first;
    let mut i = 0i32;
    if n.num >= 0 {
        while k != NONE {
            if i == n.num {
                return k;
            }
            i += 1;
            k = nodes()[k as usize].next;
        }
        return n.first;
    }
    let want = tslice(n.value);
    while k != NONE {
        let o = nodes()[k as usize];
        let v = if o.value.len > 0 { tslice(o.value) } else { tslice(o.x) };
        if v == want {
            nodes()[id as usize].num = i;
            return k;
        }
        i += 1;
        k = o.next;
    }
    nodes()[id as usize].num = 0;
    n.first
}

/// POST every form control on the screen plus the node's data to its "post".
fn post_from(id: u16) -> bool {
    if fstate() != F_IDLE {
        return false;
    }
    let n = nodes()[id as usize];
    let mut w = W { n: 0, over: false };
    w.s(b"{\"fields\":{");
    let mut first = true;
    let total = st().nnodes;
    for k in 0..total {
        let f = nodes()[k];
        if f.name.len == 0 || (f.kind != K_FIELD && f.kind != K_TOGGLE && f.kind != K_SELECT) {
            continue;
        }
        if !first {
            w.b(b',');
        }
        first = false;
        w.qs(tslice(f.name));
        w.b(b':');
        if f.kind == K_TOGGLE {
            if f.on != 0 {
                w.s(b"true");
            } else {
                w.s(b"false");
            }
        } else if f.kind == K_SELECT {
            let o = select_current(k as u16);
            if o != NONE {
                let on = nodes()[o as usize];
                if on.value.len > 0 {
                    w.qs(tslice(on.value));
                } else {
                    w.qs(tslice(on.x));
                }
            } else {
                w.qs(tslice(f.value));
            }
        } else {
            w.qs(field_text(k as u16));
        }
    }
    w.s(b"},\"data\":");
    if n.data.len > 0 {
        w.s(tslice(n.data));
    } else {
        w.s(b"null");
    }
    w.s(b",\"from\":");
    let s = st();
    let plen = s.plen;
    let mut cur = [0u8; PATH_MAX];
    cur[..plen].copy_from_slice(&s.path[..plen]);
    w.qs(&cur[..plen]);
    w.b(b'}');
    if w.over {
        msg_clear();
        msg_add(b"form too large to send");
        s.failed = true;
        return true;
    }
    wr(core::ptr::addr_of_mut!(REQ_BLEN), w.n);
    let target = tslice(n.post);
    let mut p = [0u8; PATH_MAX];
    let pl = target.len().min(PATH_MAX);
    p[..pl].copy_from_slice(&target[..pl]);
    request(&p[..pl], true, false)
}

fn go_path(target: &[u8]) -> bool {
    if target.is_empty() || target.len() > PATH_MAX || fstate() != F_IDLE {
        return false;
    }
    let mut p = [0u8; PATH_MAX];
    let pl = target.len();
    p[..pl].copy_from_slice(target);
    let s = st();
    if s.root != NONE && s.plen > 0 && &s.path[..s.plen] != &p[..pl] {
        if s.nhist == HIST {
            for i in 1..HIST {
                s.hist[i - 1] = s.hist[i];
                s.hlen[i - 1] = s.hlen[i];
            }
            s.nhist -= 1;
        }
        let k = s.nhist;
        let cl = s.plen;
        s.hist[k][..cl].copy_from_slice(&s.path[..cl]);
        s.hlen[k] = cl;
        s.nhist += 1;
    }
    s.path[..pl].copy_from_slice(&p[..pl]);
    s.plen = pl;
    request(&p[..pl], false, false)
}

fn back() -> bool {
    let s = st();
    if s.nhist == 0 || fstate() != F_IDLE {
        return false;
    }
    s.nhist -= 1;
    let k = s.nhist;
    let l = s.hlen[k];
    let mut p = [0u8; PATH_MAX];
    p[..l].copy_from_slice(&s.hist[k][..l]);
    s.path[..l].copy_from_slice(&p[..l]);
    s.plen = l;
    request(&p[..l], false, false)
}

fn reload(keep: bool) -> bool {
    let s = st();
    let l = s.plen;
    if l == 0 {
        return false;
    }
    let mut p = [0u8; PATH_MAX];
    p[..l].copy_from_slice(&s.path[..l]);
    request(&p[..l], false, keep)
}

fn begin_edit(id: u16) {
    let cur = field_text(id);
    let s = st();
    let n = cur.len().min(EDIT_MAX);
    let mut tmp = [0u8; EDIT_MAX];
    tmp[..n].copy_from_slice(&cur[..n]);
    s.ebuf[..n].copy_from_slice(&tmp[..n]);
    s.elen = n;
    s.editing = id;
    s.shift = false;
    s.sym = false;
}

fn commit_edit() {
    let s = st();
    let id = s.editing;
    if id == NONE {
        return;
    }
    let mut slot = MAX_EDITS;
    for i in 0..s.nedits {
        if s.edits[i].node == id {
            slot = i;
        }
    }
    if slot == MAX_EDITS && s.nedits < MAX_EDITS {
        slot = s.nedits;
        s.nedits += 1;
    }
    if slot < MAX_EDITS {
        let n = s.elen.min(EDIT_MAX);
        s.edits[slot].node = id;
        s.edits[slot].len = n as u16;
        let mut tmp = [0u8; EDIT_MAX];
        tmp[..n].copy_from_slice(&s.ebuf[..n]);
        s.edits[slot].buf[..n].copy_from_slice(&tmp[..n]);
    }
    s.editing = NONE;
    if nodes()[id as usize].post.len > 0 {
        post_from(id);
    }
}

fn key(code: u16) -> bool {
    let s = st();
    match code {
        KEY_SHIFT => s.shift = !s.shift,
        KEY_SYM => s.sym = !s.sym,
        KEY_DEL => {
            if s.elen > 0 {
                s.elen -= 1;
            }
        }
        KEY_DONE => commit_edit(),
        c if c < 0x80 => {
            if s.elen < EDIT_MAX {
                s.ebuf[s.elen] = c as u8;
                s.elen += 1;
            }
            s.shift = false;
        }
        _ => {}
    }
    true
}

fn act(h: Hit) -> bool {
    match h.what {
        H_GO | H_CHIP => {
            let n = nodes()[h.node as usize];
            go_path(tslice(n.go))
        }
        H_POST => post_from(h.node),
        H_BACK => back(),
        H_RETRY => reload(false),
        H_FIELD => {
            begin_edit(h.node);
            true
        }
        H_TOGGLE => {
            let ix = h.node as usize;
            nodes()[ix].on = if nodes()[ix].on != 0 { 0 } else { 1 };
            if nodes()[ix].post.len > 0 {
                post_from(h.node);
            }
            true
        }
        H_SELECT => {
            let ix = h.node as usize;
            let _ = select_current(h.node);
            let mut count = 0i32;
            let mut k = nodes()[ix].first;
            while k != NONE {
                count += 1;
                k = nodes()[k as usize].next;
            }
            if count > 0 {
                nodes()[ix].num = (nodes()[ix].num.max(0) + 1) % count;
            }
            if nodes()[ix].post.len > 0 {
                post_from(h.node);
            }
            true
        }
        H_KEY => key(h.node),
        _ => false,
    }
}

/// A response arrived: parse it into the node arena.
fn load(keep: bool) {
    let off = rd(core::ptr::addr_of!(F_OFF)).min(RESP_MAX);
    let len = rd(core::ptr::addr_of!(F_LEN)).min(RESP_MAX - off);
    let status = rd(core::ptr::addr_of!(F_STATUS));
    let body = unsafe { core::slice::from_raw_parts((DESK_BASE + off) as *const u8, len) };
    let s = st();
    s.text_len = 0;
    s.nnodes = 0;
    s.navbar = NONE;
    s.refresh_s = 0;
    s.nedits = 0;
    s.editing = NONE;
    s.at_len = 0;
    let mut p = P { b: body, i: 0, ok: true };
    let root = if p.peek() == b'{' { p.node(0, K_COLUMN) } else { NONE };
    if !p.ok || root == NONE || nodes()[root as usize].kind != K_SCREEN {
        s.root = NONE;
        if (301..=308).contains(&status) {
            // it sends whoever has not given the PIN to its own door
            s.failed = false;
            msg_clear();
            msg_add(b"The HOM3 app is locked. Its own page asks for the PIN: HOM3, above, goes back to it.");
            return;
        }
        s.failed = true;
        let mut num = [0u8; 20];
        let nl = fmt_u(status as u64, &mut num);
        msg_clear();
        msg_add(b"the app answered ");
        msg_add(&num[..nl]);
        msg_add(b": ");
        msg_add(&body[..body.len().min(110)]);
        return;
    }
    s.root = root;
    s.failed = false;
    s.mlen = 0;
    if s.at_len > 0 {
        let l = s.at_len;
        let mut tmp = [0u8; PATH_MAX];
        tmp[..l].copy_from_slice(&s.at[..l]);
        s.path[..l].copy_from_slice(&tmp[..l]);
        s.plen = l;
    }
    if !keep {
        s.scroll = 0;
    }
}

// ------------------------------------------------------------------ public
/// Spawn the fetch thread (once threads run). The first screen is /ui/.
pub fn start() -> bool {
    let s = st();
    if s.started {
        return true;
    }
    s.started = true;
    s.path[..4].copy_from_slice(b"/ui/");
    s.plen = 4;
    msg_clear();
    msg_add(b"waiting for the HOM3 app to start ...");
    sched::spawn("desk", 1, fetch_thread).is_some()
}

/// What the HOM3 and MESH tabs show: the app's pages; or, where there is no
/// app on the card, or it is not started, that, instead of waiting for one.
static INSTEAD: AtomicU8 = AtomicU8::new(PAGES);
const PAGES: u8 = 0;
const ALONE: u8 = 1;
const WAITS: u8 = 2;
/// The tab in view has to be drawn again for it.
static AGAIN: AtomicBool = AtomicBool::new(false);
/// The terminal has said how to begin (`opens_on`).
static GREETED: AtomicBool = AtomicBool::new(false);

/// There is an app on this card, started or not.
pub fn has_app() -> bool {
    INSTEAD.load(Ordering::Acquire) != ALONE
}

/// The tab HOM3OS's screens open on after the PIN: HOM3, where the app's pages
/// are. HOM3OS alone has none, so it opens on its terminal, which says once
/// how to begin.
pub fn opens_on() -> usize {
    if has_app() {
        return 0;
    }
    if !GREETED.swap(true, Ordering::AcqRel) {
        crate::puts("\nThis is HOM3OS's terminal. Type help and press Enter: it lists the commands.\n> ");
    }
    crate::repl::TERM
}

/// This card has HOM3OS alone.
pub fn alone() {
    INSTEAD.store(ALONE, Ordering::Release);
    no_app();
    AGAIN.store(true, Ordering::Release);
}

/// The app is not started while there are no random numbers for its keys
/// (random.rs), or is started now that there are.
pub fn waits(on: bool) {
    INSTEAD.store(if on { WAITS } else { PAGES }, Ordering::Release);
    if on {
        no_app();
    } else {
        msg_clear();
        msg_add(b"waiting for the HOM3 app to start ...");
    }
    AGAIN.store(true, Ordering::Release);
}

fn no_app() {
    msg_clear();
    msg_add(if INSTEAD.load(Ordering::Acquire) == ALONE {
        b"This is HOM3OS alone. The HOM3 app, whose pages these two tabs show, comes with the image \"HOM3OS with the HOM3 app\": hom3.org. Or build it in yourself: os/README.md"
    } else if !crate::random::asks() {
        b"The HOM3 app waits. It makes its keys from random numbers, and a recovery start leaves the chip's generator for them alone. Start HOM3OS once as usual. After that the app runs in a recovery start too."
    } else {
        b"The HOM3 app waits. It makes its keys from random numbers, and this machine's generator gives none that can be relied on. HOM3OS asks it again by itself, and the app starts when it answers. The TERM tab says more: type random. If it stays like this after the power was off and on: contact@hom3.org"
    });
    st().reload_pending = false;
    st().failed = false;
}

/// Make `view` (0 = HOM3, 1 = MESH) the active desk tab. Its first visit
/// opens `home`; later visits return to where it was and reload it.
pub fn show(view: usize, home: &[u8]) -> bool {
    let s = st();
    if view >= VIEWS || (view == s.view && (s.plen > 0 || s.root != NONE)) {
        return false;
    }
    let cur = s.view;
    let mut saved = NOVIEW;
    saved.path = s.path;
    saved.plen = s.plen;
    saved.hist = s.hist;
    saved.hlen = s.hlen;
    saved.nhist = s.nhist;
    saved.scroll = s.scroll;
    s.views[cur] = saved;
    let next = s.views[view];
    if next.plen == 0 {
        let n = home.len().min(PATH_MAX);
        s.path[..n].copy_from_slice(&home[..n]);
        s.plen = n;
        s.nhist = 0;
        s.scroll = 0;
    } else {
        s.path = next.path;
        s.plen = next.plen;
        s.hist = next.hist;
        s.hlen = next.hlen;
        s.nhist = next.nhist;
        s.scroll = next.scroll;
    }
    s.view = view;
    s.root = NONE;
    s.nnodes = 0;
    s.navbar = NONE;
    s.editing = NONE;
    s.nedits = 0;
    s.refresh_s = 0;
    msg_clear();
    msg_add(b"loading ...");
    s.reload_pending = true;
    if INSTEAD.load(Ordering::Acquire) != PAGES {
        no_app();
    }
    true
}

/// Open a screen by path (the terminal's `desk <path>`).
pub fn open(path: &[u8]) -> bool {
    go_path(path)
}

/// The app server came up: load the current screen.
pub fn app_ready() -> bool {
    if st().root == NONE {
        reload(false)
    } else {
        false
    }
}

/// Main-loop hook: completed fetches and timed refreshes. True = repaint.
pub fn poll(now_ms: u64) -> bool {
    let mut repaint = AGAIN.swap(false, Ordering::AcqRel);
    if fstate() == F_DONE && rd(core::ptr::addr_of!(F_VIEW)) != st().view {
        set_fstate(F_IDLE); // answer for the other tab: drop it
        st().reload_pending = true;
    }
    if fstate() == F_DONE {
        let ok = rd(core::ptr::addr_of!(F_OK)) != 0;
        let keep = rd(core::ptr::addr_of!(F_KEEP)) != 0;
        if ok {
            load(keep);
            st().last_ok = now_ms;
        } else {
            let e = rd(core::ptr::addr_of!(F_ERR));
            msg_clear();
            msg_add(e.as_bytes());
            st().failed = true;
        }
        set_fstate(F_IDLE);
        repaint = true;
    }
    let s = st();
    if s.reload_pending && fstate() == F_IDLE && s.plen > 0 {
        s.reload_pending = false;
        reload(true);
        repaint = true;
    }
    if fstate() == F_IDLE && s.root != NONE && s.refresh_s > 0 && s.editing == NONE && s.nedits == 0 && !s.press {
        if now_ms >= s.last_ok + s.refresh_s * 1000 {
            s.last_ok = now_ms;
            reload(true);
        }
    }
    repaint
}

pub fn press(x: usize, y: usize) {
    let s = st();
    s.press = true;
    s.px = x;
    s.py = y;
    s.pscroll = s.scroll;
    s.dragged = false;
}

/// Finger moved while down: scroll. True = the content moved (repaint).
pub fn drag(_x: usize, y: usize) -> bool {
    let s = st();
    if !s.press {
        return false;
    }
    let dy = y as i64 - s.py as i64;
    if !s.dragged && (dy > 14 || dy < -14) {
        s.dragged = true;
    }
    if !s.dragged {
        return false;
    }
    let max = s.content_h.saturating_sub(s.view_h) as i64;
    let ns = (s.pscroll - dy).clamp(0, max.max(0));
    if ns != s.scroll {
        s.scroll = ns;
        true
    } else {
        false
    }
}

/// Finger lifted: a tap (no drag) acts on what is under it. True = repaint.
pub fn release() -> bool {
    let s = st();
    if !s.press {
        return false;
    }
    s.press = false;
    if s.dragged {
        return false;
    }
    let (x, y) = (s.px, s.py);
    let mut found = NOHIT;
    for i in 0..s.nhits {
        let h = s.hits[i];
        if x >= h.r.x && x < h.r.x + h.r.w && y >= h.r.y && y < h.r.y + h.r.h {
            found = h; // the last one drawn (innermost, or the keyboard) wins
        }
    }
    if found.what == 0 {
        return false;
    }
    act(found)
}

// ------------------------------------------------------------------ layout
struct Ctx<'a> {
    cv: &'a Canvas,
    t: &'a Theme,
    top: i64,
    bot: i64,
    origin: i64,
    pad: usize,
    gap: usize,
}

fn font_for(style: u8) -> &'static Font {
    match style {
        S_H1 => &font::TITLE,
        S_SUB | S_MUTED | S_MONO | S_HEAD => &font::SMALL,
        _ => &font::UI,
    }
}

fn color(t: &Theme, style: u8) -> u32 {
    match style {
        S_H1 | S_H2 | S_ACCENT | S_OK | S_HEAD => t.accent,
        S_SUB | S_MUTED => t.dim,
        S_WARN | S_BAD => t.warn,
        _ => t.text,
    }
}

fn width(s: &[u8], f: &Font) -> usize {
    let mut w = 0;
    for &c in s {
        w += f.glyph(c).adv as usize;
    }
    w
}

/// How many bytes fit in `maxw` (with room for "..." when cut).
fn fit(s: &[u8], f: &Font, maxw: usize) -> (usize, bool) {
    if width(s, f) <= maxw {
        return (s.len(), false);
    }
    let ell = width(b"...", f);
    let mut w = 0;
    let mut k = 0;
    while k < s.len() {
        let a = f.glyph(s[k]).adv as usize;
        if w + a + ell > maxw {
            break;
        }
        w += a;
        k += 1;
    }
    (k, true)
}

/// Word wrap into line spans; explicit newlines break; long words split.
fn wrap(s: &[u8], f: &Font, maxw: usize, out: &mut [(usize, usize); MAX_LINES]) -> usize {
    let mut n = 0;
    let mut start = 0;
    let mut i = 0;
    let mut last_space = usize::MAX;
    let mut wdt = 0usize;
    while i < s.len() && n < MAX_LINES {
        let c = s[i];
        if c == b'\n' {
            out[n] = (start, i);
            n += 1;
            i += 1;
            start = i;
            wdt = 0;
            last_space = usize::MAX;
            continue;
        }
        let adv = f.glyph(c).adv as usize;
        if wdt + adv > maxw && i > start {
            if last_space != usize::MAX && last_space > start {
                out[n] = (start, last_space);
                n += 1;
                start = last_space + 1;
            } else {
                out[n] = (start, i);
                n += 1;
                start = i;
            }
            i = start;
            wdt = 0;
            last_space = usize::MAX;
            continue;
        }
        if c == b' ' {
            last_space = i;
        }
        wdt += adv;
        i += 1;
    }
    if n < MAX_LINES && start < s.len() {
        out[n] = (start, s.len());
        n += 1;
    }
    if n == 0 {
        out[0] = (0, 0);
        n = 1;
    }
    n
}

fn text_h(s: &[u8], f: &Font, w: usize) -> usize {
    let mut lines = [(0usize, 0usize); MAX_LINES];
    wrap(s, f, w, &mut lines) * f.line_h as usize
}

fn has_action(n: &Node) -> bool {
    n.go.len > 0 || n.post.len > 0
}

fn action_of(n: &Node) -> u8 {
    if n.post.len > 0 {
        H_POST
    } else {
        H_GO
    }
}

fn row_slots(first: u16, w: usize, gap: usize, out: &mut [usize; 12]) -> usize {
    let mut k = first;
    let mut n = 0;
    let mut total = 0usize;
    while k != NONE && n < 12 {
        let wt = (nodes()[k as usize].w as usize).max(1);
        out[n] = wt;
        total += wt;
        n += 1;
        k = nodes()[k as usize].next;
    }
    if n == 0 {
        return 0;
    }
    let avail = w.saturating_sub(gap * (n - 1));
    for i in 0..n {
        out[i] = avail * out[i] / total.max(1);
    }
    n
}

fn kids_h(first: u16, w: usize, gap: usize) -> usize {
    let mut h = 0;
    let mut k = first;
    let mut count = 0;
    while k != NONE {
        h += measure(k, w);
        count += 1;
        k = nodes()[k as usize].next;
    }
    if count > 1 {
        h += gap * (count - 1);
    }
    h
}

fn item_h(n: &Node) -> usize {
    let pad = st().pad;
    font::UI.line_h as usize + if n.sub.len > 0 { font::SMALL.line_h as usize } else { 0 } + pad * 2 / 3
}

fn measure(id: u16, w: usize) -> usize {
    let n = nodes()[id as usize];
    let pad = st().pad;
    let gap = pad / 2;
    let ui = font::UI.line_h as usize;
    let sm = font::SMALL.line_h as usize;
    match n.kind {
        K_SCREEN => {
            let mut h = 0;
            if n.x.len > 0 {
                h += text_h(tslice(n.x), &font::TITLE, w) + gap;
            }
            h + kids_h(n.first, w, gap)
        }
        K_COLUMN => kids_h(n.first, w, gap),
        K_ROW => {
            let mut slots = [0usize; 12];
            let cnt = row_slots(n.first, w, gap, &mut slots);
            let mut h = 0;
            let mut k = n.first;
            let mut i = 0;
            while k != NONE && i < cnt {
                h = h.max(measure(k, slots[i]));
                i += 1;
                k = nodes()[k as usize].next;
            }
            h
        }
        K_CARD => {
            let ip = pad * 3 / 4;
            let iw = w.saturating_sub(2 * ip);
            let mut h = 2 * ip;
            if n.x.len > 0 {
                h += text_h(tslice(n.x), &font::UI, iw) + gap / 2;
            }
            h + kids_h(n.first, iw, gap)
        }
        K_TEXT => text_h(tslice(n.x), font_for(n.style), w),
        K_KV => ui + 6,
        K_LIST => {
            let mut h = 0;
            let mut k = n.first;
            let mut count = 0;
            while k != NONE {
                h += measure(k, w);
                count += 1;
                k = nodes()[k as usize].next;
            }
            if count > 1 {
                h += count - 1;
            }
            h
        }
        K_ITEM => item_h(&n),
        K_TABLE => {
            let mut rows = 0;
            let mut k = n.first;
            while k != NONE {
                rows += 1;
                k = nodes()[k as usize].next;
            }
            rows * (sm + pad / 2)
        }
        K_TR => sm + pad / 2,
        K_BUTTON => ui + pad * 2 / 3,
        K_FIELD | K_SELECT => sm + 4 + ui + pad / 2,
        K_TOGGLE => ui + pad / 2,
        K_DIVIDER => gap,
        K_SPACER => {
            if n.num > 0 {
                n.num as usize
            } else {
                pad
            }
        }
        K_BADGE => sm + 6,
        K_PROGRESS => (if n.x.len > 0 { sm + 4 } else { 0 }) + 10,
        K_IMAGE => 3 * ui,
        _ => 0,
    }
}

// ------------------------------------------------------------------ drawing
fn fill(c: &Ctx, x: usize, y: i64, w: usize, h: i64, col: u32) {
    let y0 = y.max(c.top);
    let y1 = (y + h).min(c.bot);
    if y1 <= y0 || w == 0 {
        return;
    }
    c.cv.rect(x, y0 as usize, w, (y1 - y0) as usize, col);
}

fn frame(c: &Ctx, x: usize, y: i64, w: usize, h: i64, col: u32) {
    if w < 2 || h < 2 {
        return;
    }
    fill(c, x, y, w, 1, col);
    fill(c, x, y + h - 1, w, 1, col);
    fill(c, x, y, 1, h, col);
    fill(c, x + w - 1, y, 1, h, col);
}

fn hit(c: &Ctx, x: usize, y: i64, w: usize, h: i64, what: u8, node: u16) {
    let y0 = y.max(c.top);
    let y1 = (y + h).min(c.bot);
    if y1 <= y0 || w == 0 {
        return;
    }
    let s = st();
    if s.nhits < MAX_HITS {
        s.hits[s.nhits] = Hit { r: Rect { x, y: y0 as usize, w, h: (y1 - y0) as usize }, what, node };
        s.nhits += 1;
    }
}

/// One line of text, drawn only when it lies wholly inside the clip band.
fn put(c: &Ctx, s: &[u8], x: usize, sy: i64, f: &Font, col: u32) {
    let lh = f.line_h as i64;
    if sy < c.top || sy + lh > c.bot {
        return;
    }
    if let Ok(t) = core::str::from_utf8(s) {
        c.cv.text_font(t, x, sy as usize, f, col);
    }
}

/// One line, cut with "..." to `maxw`; returns the width drawn.
fn put_fit(c: &Ctx, s: &[u8], x: usize, sy: i64, maxw: usize, f: &Font, col: u32) -> usize {
    let (k, cut) = fit(s, f, maxw);
    put(c, &s[..k], x, sy, f, col);
    let mut wdt = width(&s[..k], f);
    if cut {
        put(c, b"...", x + wdt, sy, f, col);
        wdt += width(b"...", f);
    }
    wdt
}

/// Wrapped text at content y; returns its height.
fn draw_text(c: &Ctx, s: &[u8], x: usize, y: i64, w: usize, f: &Font, col: u32) -> usize {
    let mut lines = [(0usize, 0usize); MAX_LINES];
    let n = wrap(s, f, w, &mut lines);
    let lh = f.line_h as usize;
    for k in 0..n {
        let (a, b) = lines[k];
        put(c, &s[a..b], x, c.origin + y + (k * lh) as i64, f, col);
    }
    n * lh
}

fn draw_kids(c: &Ctx, first: u16, x: usize, y: i64, w: usize) {
    let mut yy = y;
    let mut k = first;
    let mut lead = true;
    while k != NONE {
        if !lead {
            yy += c.gap as i64;
        }
        lead = false;
        let h = measure(k, w) as i64;
        let sy = c.origin + yy;
        if sy < c.bot && sy + h > c.top {
            draw(c, k, x, yy, w);
        }
        yy += h;
        k = nodes()[k as usize].next;
    }
}

fn draw(c: &Ctx, id: u16, x: usize, y: i64, w: usize) {
    let n = nodes()[id as usize];
    let pad = c.pad;
    let gap = c.gap;
    let sy = c.origin + y;
    let ui: &Font = &font::UI;
    let sm: &Font = &font::SMALL;
    let uih = ui.line_h as i64;
    let smh = sm.line_h as i64;
    match n.kind {
        K_SCREEN => {
            let mut yy = y;
            if n.x.len > 0 {
                yy += draw_text(c, tslice(n.x), x, yy, w, &font::TITLE, c.t.accent) as i64 + gap as i64;
            }
            draw_kids(c, n.first, x, yy, w);
        }
        K_COLUMN => draw_kids(c, n.first, x, y, w),
        K_ROW => {
            let mut slots = [0usize; 12];
            let cnt = row_slots(n.first, w, gap, &mut slots);
            let mut xx = x;
            let mut k = n.first;
            let mut i = 0;
            while k != NONE && i < cnt {
                draw(c, k, xx, y, slots[i]);
                xx += slots[i] + gap;
                i += 1;
                k = nodes()[k as usize].next;
            }
        }
        K_CARD => {
            let h = measure(id, w) as i64;
            fill(c, x, sy, w, h, c.t.panel);
            frame(c, x, sy, w, h, c.t.dim);
            let ip = pad * 3 / 4;
            let iw = w.saturating_sub(2 * ip);
            let mut yy = y + ip as i64;
            if n.x.len > 0 {
                yy += draw_text(c, tslice(n.x), x + ip, yy, iw, ui, c.t.accent) as i64 + (gap / 2) as i64;
            }
            draw_kids(c, n.first, x + ip, yy, iw);
            if has_action(&n) {
                hit(c, x, sy, w, h, action_of(&n), id);
            }
        }
        K_TEXT => {
            let f = font_for(n.style);
            let h = draw_text(c, tslice(n.x), x, y, w, f, color(c.t, n.style)) as i64;
            if has_action(&n) {
                hit(c, x, sy, w, h, action_of(&n), id);
            }
        }
        K_KV => {
            let h = measure(id, w) as i64;
            let val = if n.right.len > 0 { tslice(n.right) } else { tslice(n.value) };
            let vmax = w * 2 / 3;
            let (k, cut) = fit(val, ui, vmax);
            let vw = width(&val[..k], ui) + if cut { width(b"...", ui) } else { 0 };
            put_fit(c, tslice(n.x), x, sy + (h - smh) / 2, w.saturating_sub(vw + pad / 2), sm, c.t.dim);
            put_fit(c, val, x + w.saturating_sub(vw), sy + (h - uih) / 2, vmax, ui, color(c.t, n.style));
            if has_action(&n) {
                hit(c, x, sy, w, h, action_of(&n), id);
            }
        }
        K_LIST => {
            let mut yy = y;
            let mut k = n.first;
            let mut lead = true;
            while k != NONE {
                if !lead {
                    fill(c, x, c.origin + yy, w, 1, c.t.dim);
                    yy += 1;
                }
                lead = false;
                let h = measure(k, w) as i64;
                let ssy = c.origin + yy;
                if ssy < c.bot && ssy + h > c.top {
                    draw(c, k, x, yy, w);
                }
                yy += h;
                k = nodes()[k as usize].next;
            }
        }
        K_ITEM => {
            let h = item_h(&n) as i64;
            let pv = (pad / 3) as i64;
            let rtext = tslice(n.right);
            let rw = if rtext.is_empty() { 0 } else { width(rtext, sm).min(w / 3) };
            let chev = if has_action(&n) { width(b">", ui) + pad / 2 } else { 0 };
            let tw = w.saturating_sub(rw + chev + if rw > 0 { pad / 2 } else { 0 });
            put_fit(c, tslice(n.x), x, sy + pv, tw, ui, color(c.t, n.style));
            if n.sub.len > 0 {
                put_fit(c, tslice(n.sub), x, sy + pv + uih, tw, sm, c.t.dim);
            }
            if rw > 0 {
                put_fit(c, rtext, x + w.saturating_sub(chev + rw), sy + pv + (uih - smh) / 2, rw, sm, c.t.accent);
            }
            if chev > 0 {
                put(c, b">", x + w.saturating_sub(width(b">", ui)), sy + pv, ui, c.t.dim);
                hit(c, x, sy, w, h, action_of(&n), id);
            }
        }
        K_TABLE => {
            let rh = (sm.line_h as usize + pad / 2) as i64;
            let mut cols = [0usize; 12];
            let ncols = if n.first != NONE { row_slots(nodes()[n.first as usize].first, w, gap / 2, &mut cols) } else { 0 };
            let mut yy = y;
            let mut r = n.first;
            while r != NONE {
                let tr = nodes()[r as usize];
                let rsy = c.origin + yy;
                if rsy < c.bot && rsy + rh > c.top {
                    let head = tr.style == S_HEAD;
                    if head {
                        fill(c, x, rsy, w, rh, c.t.panel);
                    }
                    let mut cx = x;
                    let mut cell = tr.first;
                    let mut ci = 0;
                    while cell != NONE && ci < ncols {
                        let cn = nodes()[cell as usize];
                        let col = if head { c.t.accent } else { color(c.t, cn.style) };
                        put_fit(c, tslice(cn.x), cx + 2, rsy + (pad / 4) as i64, cols[ci].saturating_sub(4), sm, col);
                        cx += cols[ci] + gap / 2;
                        ci += 1;
                        cell = cn.next;
                    }
                    fill(c, x, rsy + rh - 1, w, 1, if head { c.t.accent } else { c.t.panel });
                    if has_action(&tr) {
                        hit(c, x, rsy, w, rh, action_of(&tr), r);
                    }
                }
                yy += rh;
                r = tr.next;
            }
        }
        K_BUTTON => {
            let h = measure(id, w) as i64;
            let (bg, fg, border) = match n.style {
                S_PRIMARY | S_ACCENT | S_OK => (c.t.accent, c.t.bg, c.t.accent),
                S_WARN | S_BAD => (c.t.panel, c.t.warn, c.t.warn),
                _ => (c.t.panel, c.t.text, c.t.accent),
            };
            fill(c, x, sy, w, h, bg);
            frame(c, x, sy, w, h, border);
            let label = tslice(n.x);
            let lw = width(label, ui).min(w.saturating_sub(pad));
            put_fit(c, label, x + w.saturating_sub(lw) / 2, sy + (h - uih) / 2, w.saturating_sub(pad), ui, fg);
            if has_action(&n) {
                hit(c, x, sy, w, h, action_of(&n), id);
            }
        }
        K_FIELD | K_SELECT => {
            put_fit(c, tslice(n.x), x, sy, w, sm, c.t.dim);
            let by = sy + smh + 4;
            let bh = (ui.line_h as usize + pad / 2) as i64;
            let editing = st().editing == id;
            fill(c, x, by, w, bh, c.t.panel);
            frame(c, x, by, w, bh, if editing { c.t.accent } else { c.t.dim });
            let ty = by + (bh - uih) / 2;
            if n.kind == K_FIELD {
                let v = field_text(id);
                if v.is_empty() {
                    put_fit(c, tslice(n.ph), x + pad / 2, ty, w.saturating_sub(pad), ui, c.t.dim);
                } else if n.style == S_SECRET {
                    let stars = [b'*'; 24];
                    put(c, &stars[..v.len().min(24)], x + pad / 2, ty, ui, c.t.text);
                } else {
                    put_fit(c, v, x + pad / 2, ty, w.saturating_sub(pad), ui, c.t.text);
                }
                hit(c, x, sy, w, by + bh - sy, H_FIELD, id);
            } else {
                let o = select_current(id);
                let label = if o != NONE { tslice(nodes()[o as usize].x) } else { tslice(n.value) };
                let arrow = width(b"v", ui);
                put_fit(c, label, x + pad / 2, ty, w.saturating_sub(pad + arrow + pad / 2), ui, c.t.text);
                put(c, b"v", x + w.saturating_sub(pad / 2 + arrow), ty, ui, c.t.accent);
                hit(c, x, sy, w, by + bh - sy, H_SELECT, id);
            }
        }
        K_TOGGLE => {
            let h = measure(id, w) as i64;
            let sw = ui.line_h as usize * 2;
            let shh = uih * 2 / 3;
            put_fit(c, tslice(n.x), x, sy + (h - uih) / 2, w.saturating_sub(sw + pad), ui, c.t.text);
            let sx = x + w.saturating_sub(sw);
            let ty = sy + (h - shh) / 2;
            let on = n.on != 0;
            fill(c, sx, ty, sw, shh, if on { c.t.accent } else { c.t.dim });
            let kn = (shh - 6).max(2);
            let kx = if on { sx + sw - 3 - kn as usize } else { sx + 3 };
            fill(c, kx, ty + 3, kn as usize, kn, c.t.bg);
            hit(c, x, sy, w, h, H_TOGGLE, id);
        }
        K_DIVIDER => fill(c, x, sy + (gap / 2) as i64, w, 1, c.t.dim),
        K_BADGE => {
            let label = tslice(n.x);
            let bw = (width(label, sm) + pad / 2).min(w);
            let h = measure(id, w) as i64;
            let bg = match n.style {
                S_WARN | S_BAD => c.t.warn,
                S_MUTED | S_SUB => c.t.dim,
                _ => c.t.accent,
            };
            fill(c, x, sy, bw, h, bg);
            put_fit(c, label, x + pad / 4, sy + 3, bw.saturating_sub(pad / 2), sm, c.t.bg);
            if has_action(&n) {
                hit(c, x, sy, bw, h, action_of(&n), id);
            }
        }
        K_PROGRESS => {
            let mut by = sy;
            if n.x.len > 0 {
                put_fit(c, tslice(n.x), x, sy, w, sm, c.t.dim);
                by += smh + 4;
            }
            let pct = n.num.clamp(0, 100) as usize;
            fill(c, x, by, w, 10, c.t.panel);
            let barc = if n.style == S_WARN || n.style == S_BAD { c.t.warn } else { c.t.accent };
            fill(c, x, by, w * pct / 100, 10, barc);
        }
        K_IMAGE => {
            let h = measure(id, w) as i64;
            frame(c, x, sy, w, h, c.t.dim);
            put_fit(c, tslice(n.x), x + pad / 2, sy + (h - smh) / 2, w.saturating_sub(pad), sm, c.t.dim);
        }
        _ => {}
    }
}

// ------------------------------------------------------------------ chrome
fn chip_h(pad: usize) -> usize {
    font::SMALL.line_h as usize + pad / 2
}

/// Sticky row above the content: back, the screen's nav chips, status.
fn navbar(cv: &Canvas, t: &Theme, area: Rect, pad: usize) -> usize {
    let s = st();
    let has_bar = s.navbar != NONE && nodes()[s.navbar as usize].first != NONE;
    let busy = fstate() != F_IDLE;
    if !has_bar && s.nhist == 0 && !(s.root != NONE && (busy || s.failed)) {
        return 0;
    }
    let sm: &Font = &font::SMALL;
    let h = chip_h(pad) as i64;
    let total = chip_h(pad) + pad;
    let c = Ctx { cv, t, top: area.y as i64, bot: (area.y + total) as i64, origin: 0, pad, gap: pad / 2 };
    let y = (area.y + pad / 2) as i64;
    let ty = y + (pad / 4) as i64;
    let right = area.x + area.w - pad;
    let mut x = area.x + pad;
    if s.nhist > 0 {
        let w = width(b"<", sm) + pad;
        fill(&c, x, y, w, h, t.panel);
        put(&c, b"<", x + pad / 2, ty, sm, t.accent);
        hit(&c, x, y, w, h, H_BACK, NONE);
        x += w + pad / 3;
    }
    if has_bar {
        let mut k = nodes()[s.navbar as usize].first;
        while k != NONE {
            let n = nodes()[k as usize];
            let label = tslice(n.x);
            let w = width(label, sm) + pad;
            if x + w > right {
                break;
            }
            let sel = n.go.len > 0 && tslice(n.go) == &s.path[..s.plen];
            fill(&c, x, y, w, h, if sel { t.accent } else { t.panel });
            put(&c, label, x + pad / 2, ty, sm, if sel { t.bg } else { t.text });
            hit(&c, x, y, w, h, H_CHIP, k);
            x += w + pad / 3;
            k = n.next;
        }
    }
    if s.root != NONE && (busy || s.failed) {
        let mut m = [0u8; MSG_MAX];
        let ml = s.mlen.min(MSG_MAX);
        m[..ml].copy_from_slice(&s.msg[..ml]);
        let shown: &[u8] = if busy { &b"..."[..] } else { &m[..ml] };
        let avail = right.saturating_sub(x + pad / 2);
        let sw = width(shown, sm).min(avail);
        put_fit(&c, shown, right.saturating_sub(sw), ty, avail, sm, if busy { t.dim } else { t.warn });
    }
    fill(&c, area.x + pad, (area.y + total - 2) as i64, area.w.saturating_sub(2 * pad), 1, t.dim);
    total
}

fn kb_key_h(pad: usize) -> usize {
    (font::UI.line_h as usize + pad / 2).min(64)
}

fn kb_h(pad: usize) -> usize {
    font::UI.line_h as usize + pad + 5 * (kb_key_h(pad) + pad / 4) + pad / 2
}

fn keyboard(cv: &Canvas, t: &Theme, area: Rect, top: usize, pad: usize) {
    let s = st();
    let bottom = area.y + area.h;
    let c = Ctx { cv, t, top: top as i64, bot: bottom as i64, origin: 0, pad, gap: pad / 2 };
    fill(&c, area.x, top as i64, area.w, (bottom - top) as i64, t.panel);
    let ui: &Font = &font::UI;
    let sm: &Font = &font::SMALL;
    let ly = (top + pad / 2) as i64;
    let mut x = area.x + pad;
    if s.editing != NONE {
        let label = tslice(nodes()[s.editing as usize].x);
        if !label.is_empty() {
            x += put_fit(&c, label, x, ly + ((ui.line_h as i64) - (sm.line_h as i64)) / 2, area.w / 3, sm, t.dim) + pad / 2;
        }
    }
    let secret = s.editing != NONE && nodes()[s.editing as usize].style == S_SECRET;
    let mut v = [0u8; EDIT_MAX];
    let vl = s.elen.min(EDIT_MAX);
    v[..vl].copy_from_slice(&s.ebuf[..vl]);
    if secret {
        for b in v[..vl].iter_mut() {
            *b = b'*';
        }
    }
    let cursor_w = width(b"_", ui);
    let maxw = (area.x + area.w).saturating_sub(x + pad + cursor_w);
    let mut start = 0;
    while start < vl && width(&v[start..vl], ui) > maxw {
        start += 1;
    }
    put(&c, &v[start..vl], x, ly, ui, t.text);
    put(&c, b"_", x + width(&v[start..vl], ui), ly, ui, t.accent);
    let kh = kb_key_h(pad);
    let kg = pad / 4;
    let cols = 10;
    let kw = area.w.saturating_sub(2 * pad + (cols - 1) * kg) / cols;
    let ky0 = top + ui.line_h as usize + pad;
    let rows = if s.sym { &KB_SYM } else { &KB_ABC };
    for (ri, row) in rows.iter().enumerate() {
        let indent = (cols - row.len().min(cols)) * (kw + kg) / 2;
        for (ci, &ch) in row.iter().enumerate() {
            let kx = area.x + pad + indent + ci * (kw + kg);
            let ky = (ky0 + ri * (kh + kg)) as i64;
            fill(&c, kx, ky, kw, kh as i64, t.bg);
            let shown = if s.shift && !s.sym { ch.to_ascii_uppercase() } else { ch };
            let one = [shown];
            let lw = width(&one, ui);
            put(&c, &one, kx + kw.saturating_sub(lw) / 2, ky + ((kh as i64) - (ui.line_h as i64)) / 2, ui, t.text);
            hit(&c, kx, ky, kw, kh as i64, H_KEY, shown as u16);
        }
    }
    let ky = (ky0 + 4 * (kh + kg)) as i64;
    let ctl: [(&str, u16, usize); 5] = [("shift", KEY_SHIFT, 1), ("#+=", KEY_SYM, 1), ("space", b' ' as u16, 4), ("del", KEY_DEL, 2), ("done", KEY_DONE, 2)];
    let mut kx = area.x + pad;
    for (label, code, span) in ctl.iter() {
        let w = span * kw + (span - 1) * kg;
        let on = (*code == KEY_SHIFT && s.shift) || (*code == KEY_SYM && s.sym);
        let done = *code == KEY_DONE;
        fill(&c, kx, ky, w, kh as i64, if done || on { t.accent } else { t.bg });
        let lw = width(label.as_bytes(), sm);
        put(&c, label.as_bytes(), kx + w.saturating_sub(lw) / 2, ky + ((kh as i64) - (sm.line_h as i64)) / 2, sm, if done || on { t.bg } else { t.text });
        hit(&c, kx, ky, w, kh as i64, H_KEY, *code);
        kx += w + kg;
    }
}

/// Draw the desk into `area` (the body below the tab strip and status line).
pub fn render(cv: &Canvas, t: &Theme, area: Rect) {
    let pad = (cv.w / 40).max(8);
    {
        let s = st();
        s.nhits = 0;
        s.pad = pad;
    }
    cv.rect(area.x, area.y, area.w, area.h, t.bg);
    let nb = navbar(cv, t, area, pad);
    let top = area.y + nb;
    let editing = st().editing != NONE;
    let kb = if editing { kb_h(pad).min(area.h / 2) } else { 0 };
    let bot = (area.y + area.h).saturating_sub(kb);
    let view_h = bot.saturating_sub(top);
    st().view_h = view_h;
    let root = st().root;
    if root == NONE {
        let c = Ctx { cv, t, top: top as i64, bot: bot as i64, origin: top as i64, pad, gap: pad / 2 };
        let mut m = [0u8; MSG_MAX];
        let ml = st().mlen.min(MSG_MAX);
        m[..ml].copy_from_slice(&st().msg[..ml]);
        let failed = st().failed;
        let w = area.w.saturating_sub(2 * pad);
        let h = draw_text(&c, &m[..ml], area.x + pad, pad as i64, w, &font::UI, if failed || INSTEAD.load(Ordering::Acquire) == WAITS { t.warn } else { t.dim });
        if failed {
            let by = (top + pad + h + pad) as i64;
            let bw = (width(b"Retry", &font::UI) + 2 * pad).min(w);
            let bh = (font::UI.line_h as usize + pad * 2 / 3) as i64;
            fill(&c, area.x + pad, by, bw, bh, t.panel);
            frame(&c, area.x + pad, by, bw, bh, t.accent);
            put(&c, b"Retry", area.x + 2 * pad, by + (bh - font::UI.line_h as i64) / 2, &font::UI, t.text);
            hit(&c, area.x + pad, by, bw, bh, H_RETRY, NONE);
        }
        st().content_h = 0;
        return;
    }
    let w = area.w.saturating_sub(2 * pad);
    let content_h = measure(root, w) + pad;
    let max = content_h.saturating_sub(view_h) as i64;
    {
        let s = st();
        s.content_h = content_h;
        if s.scroll > max {
            s.scroll = max.max(0);
        }
        if s.scroll < 0 {
            s.scroll = 0;
        }
    }
    let scroll = st().scroll;
    let c = Ctx { cv, t, top: top as i64, bot: bot as i64, origin: top as i64 + (pad / 2) as i64 - scroll, pad, gap: pad / 2 };
    draw(&c, root, area.x + pad, 0, w);
    if content_h > view_h && view_h > 0 {
        let bar_h = (view_h * view_h / content_h).max(pad);
        let bar_h = bar_h.min(view_h);
        let bar_y = top + (view_h.saturating_sub(bar_h) as i64 * scroll / max.max(1)) as usize;
        cv.rect(area.x + area.w - 4, bar_y, 3, bar_h, t.dim);
    }
    if editing {
        keyboard(cv, t, area, bot, pad);
    }
}
