//! Text for the native client: real TrueType faces (ttf.rs) from the image's
//! font folder, any Unicode character the faces cover, colour emoji from the
//! emoji face (emoji.rs, loaded on first use), glyphs drawn once and cached.
//! If no fonts are found, the kernel's ASCII atlas (font.rs) is used.
//! The Python model (model/nfe_model.py) does the same, byte for byte.
//!
//! The text gamma and the blur of a glyph's shadow follow Skia's own routines (SkMaskGamma,
//! SkGaussFilter, SkMaskBlurFilter): Copyright Google Inc., BSD terms, THIRD_PARTY_NOTICES.md.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::emoji::{self, Emoji};
use crate::font;
use crate::gfx::Canvas;
use crate::ttf::{self, Face};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Style {
    Title,
    Ui,
    Small,
    Mono,
    /// a page's own size: kind 0 sans, 1 bold, 2 mono, 3 mono bold, 4 serif, 5 serif bold, plus
    /// ITALIC (8) for slanted; size in px (9..64)
    Px(u8, u16),
    /// a page's text as a browser sets it: the kind as for Px, the size in 64ths of a px (the
    /// page's CSS size at the screen's scale, not rounded to a pixel); each glyph advances by its
    /// own width at that size (kerned as the face says), placed to a quarter of a pixel
    Fr(u8, u16),
}

/// Pixel sizes of the four named styles.
pub const SIZES: [u32; 4] = [34, 21, 15, 15];

/// The largest text drawn, in px: a 96 CSS px heading on a 4K monitor (a CSS px at 2).
pub const MAX_TEXT_PX: u32 = 192;

pub fn size_of(st: Style) -> u32 {
    match st {
        Style::Title => crate::gfx::dp(SIZES[0] as i32) as u32,
        Style::Ui => crate::gfx::dp(SIZES[1] as i32) as u32,
        Style::Small => crate::gfx::dp(SIZES[2] as i32) as u32,
        Style::Mono => crate::gfx::dp(SIZES[3] as i32) as u32,
        Style::Px(_, s) => (s as u32).max(9).min(MAX_TEXT_PX),
        Style::Fr(_, s) => ((s as u32 + 32) / 64).max(9).min(MAX_TEXT_PX),
    }
}

/// A style's size in 64ths of a px.
pub fn size64_of(st: Style) -> u32 {
    match st {
        Style::Fr(_, s) => (s as u32).max(9 * 64).min(MAX_TEXT_PX * 64),
        _ => size_of(st) * 64,
    }
}

/// The kind's italic bit: the face's glyphs slanted, as a browser makes an italic the family
/// does not have.
pub const ITALIC: u8 = 8;

/// How far italic glyphs lean: Skia's synthetic oblique (x moves right a quarter of the height).
const SKEW: f64 = 0.25;

/// 0 sans, 1 bold, 2 mono, 3 mono bold, 4 serif, 5 serif bold (unknown: sans), plus ITALIC
pub fn kind_of(st: Style) -> u8 {
    match st {
        Style::Title => 1,
        Style::Mono => 2,
        Style::Px(k, _) | Style::Fr(k, _) => (if (k & 7) > 5 { 0 } else { k & 7 }) | (k & ITALIC),
        _ => 0,
    }
}

/// The kind for text: bold, family (0 sans, 1 mono, 2 serif) and italic.
pub fn kind_for(bold: bool, family: u8, italic: bool) -> u8 {
    let k = match (family, bold) {
        (1, false) => 2,
        (1, true) => 3,
        (2, false) => 4,
        (2, true) => 5,
        (_, true) => 1,
        _ => 0,
    };
    k | if italic { ITALIC } else { 0 }
}

struct Glyph {
    w: usize,
    h: usize,
    left: i64,
    top: i64,
    adv: i64,
    /// the advance in 64ths of a px (adv x 64, or the glyph's own at a page's size)
    adv64: i64,
    /// which face drew it (Faces::by_id; EMOJI for the colour face or none) and its glyph there:
    /// what kerning goes by
    face: u8,
    gid: u32,
    cov: Vec<u8>,
    /// premultiplied RGBA for a colour emoji; coverage is unused then
    color: Option<Vec<u8>>,
}

/// The faces, read once and shared by every thread that draws text (the panel's and the page
/// layout thread); each thread keeps its own glyphs.
struct Faces {
    sans: Face,
    bold: Option<Face>,
    mono: Option<Face>,
    /// the mono face's bold, and serif upright and bold, when the image has them
    mono_bold: Option<Face>,
    serif: Option<Face>,
    serif_bold: Option<Face>,
    /// DejaVu Sans when the primary face is another family: covers what it lacks
    wide: Option<Face>,
    emoji_path: Option<std::path::PathBuf>,
    /// the colour emoji face, loaded the first time a character needs it (10 MB: not at start-up)
    emoji: std::sync::OnceLock<Option<Emoji>>,
}

/// A glyph from no outline face (the colour emoji face, or a stand-in)
const EMOJI: u8 = 255;

impl Faces {
    fn emoji(&self) -> Option<&Emoji> {
        self.emoji.get_or_init(|| self.emoji_path.as_ref().and_then(|p| load(p)).and_then(|face| Emoji::new(face).ok())).as_ref()
    }

    /// A face by its number in `order`.
    fn by_id(&self, id: u8) -> Option<&Face> {
        match id {
            0 => Some(&self.sans),
            1 => self.bold.as_ref(),
            2 => self.mono.as_ref(),
            3 => self.mono_bold.as_ref(),
            4 => self.serif.as_ref(),
            5 => self.serif_bold.as_ref(),
            6 => self.wide.as_ref(),
            _ => None,
        }
    }
}

/// A quick hash for the glyph and metrics tables: their keys are made here, not given from
/// outside, so they need no hash that resists chosen keys (a text is measured glyph by glyph,
/// many times a layout: the standard hash was a quarter of a page's layout time)
#[derive(Default, Clone, Copy)]
struct Quick(u64);

impl Quick {
    fn add(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl std::hash::Hasher for Quick {
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.add(*b as u64);
        }
    }
    fn write_u8(&mut self, i: u8) {
        self.add(i as u64);
    }
    fn write_u16(&mut self, i: u16) {
        self.add(i as u64);
    }
    fn write_u32(&mut self, i: u32) {
        self.add(i as u64);
    }
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

type QuickMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<Quick>>;

/// A thread's text: the shared faces and what this thread has drawn with them.
struct Sys {
    f: std::sync::Arc<Faces>,
    /// (ascent, line height, descent) per style, computed on first use
    metrics: QuickMap<Style, (i64, i64, i64)>,
    /// glyphs by style, character, emoji or not, and quarter of a pixel
    cache: QuickMap<(Style, char, bool, u8), Glyph>,
    /// kerning in font units by face and glyph pair
    kerns: QuickMap<(u8, u32, u32), i32>,
    /// glyphs by glyph number (a ligature has no character): style, face, glyph, quarter pixel
    gcache: QuickMap<(Style, u8, u32, u8), Glyph>,
    /// glyphs' shadows: style, the glyph (ligature, face, glyph, character, preference, quarter
    /// pixel) and the blur in 64ths of a px
    shades: QuickMap<(Style, bool, u8, u32, char, bool, u8, i32), std::rc::Rc<Shade>>,
    /// the bytes those hold (they are let go past 8 MB)
    shade_bytes: usize,
}

static FACES: std::sync::Mutex<Option<std::sync::Arc<Faces>>> = std::sync::Mutex::new(None);
/// counts the times faces were loaded: a thread whose text was made from older ones remakes it
static LOADS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

thread_local! {
    static SYS: RefCell<Option<Sys>> = const { RefCell::new(None) };
    static SEEN: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
}

/// This thread's text (none when no faces were loaded: the atlas is used then).
fn with_sys<R>(f: impl FnOnce(Option<&mut Sys>) -> R) -> R {
    let loads = LOADS.load(std::sync::atomic::Ordering::Acquire);
    SYS.with(|cell| {
        let mut b = cell.borrow_mut();
        if SEEN.with(|s| s.replace(loads)) != loads {
            let faces = FACES.lock().unwrap_or_else(|e| e.into_inner()).clone();
            *b = faces.map(|f| Sys { f, metrics: QuickMap::default(), cache: QuickMap::default(), kerns: QuickMap::default(), gcache: QuickMap::default(), shades: QuickMap::default(), shade_bytes: 0 });
        }
        f(b.as_mut())
    })
}

fn load(path: &std::path::Path) -> Option<Face> {
    let d = std::fs::read(path).ok()?;
    Face::new(d).ok()
}

/// Pick a face file in dir: the exact name first, else the first .ttf whose lower-case
/// name contains every word in `want` and none in `avoid`.
fn pick(dir: &str, exact: &str, want: &[&str], avoid: &[&str]) -> Option<std::path::PathBuf> {
    let p = std::path::Path::new(dir).join(exact);
    if p.is_file() {
        return Some(p);
    }
    let mut names: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            names.push(e.file_name().to_string_lossy().to_string());
        }
    }
    names.sort();
    for n in names.iter() {
        let low = n.to_lowercase();
        if low.ends_with(".ttf") && want.iter().all(|w| low.contains(w)) && !avoid.iter().any(|a| low.contains(a)) {
            return Some(std::path::Path::new(dir).join(n));
        }
    }
    None
}

/// Load the faces from a folder. Returns a one-line description, or why it fell back.
pub fn init(dir: &str) -> Result<String, String> {
    // the app's own faces first when the image has them, then DejaVu
    let sans_p = pick(dir, "SpaceGrotesk-Regular.ttf", &["spacegrotesk", "regular"], &["bold", "light", "medium", "semibold"])
        .or_else(|| pick(dir, "DejaVuSans.ttf", &["sans"], &["mono", "bold", "oblique", "italic", "condensed", "light", "serif"]))
        .ok_or_else(|| format!("no sans face in {}", dir))?;
    let sans = load(&sans_p).ok_or_else(|| format!("{} is not a usable TrueType font", sans_p.display()))?;
    let bold_p = pick(dir, "SpaceGrotesk-Bold.ttf", &["spacegrotesk", "bold"], &["semibold"])
        .or_else(|| pick(dir, "DejaVuSans-Bold.ttf", &["sans", "bold"], &["mono", "oblique", "italic", "condensed", "serif"]));
    let mono_p = pick(dir, "JetBrainsMono-Regular.ttf", &["jetbrainsmono", "regular"], &["bold", "italic", "light", "medium"])
        .or_else(|| pick(dir, "DejaVuSansMono.ttf", &["mono"], &["bold", "oblique", "italic"]));
    let bold = bold_p.as_ref().and_then(|p| load(p));
    let mono = mono_p.as_ref().and_then(|p| load(p));
    // the mono face's own bold (no other family's: a different face would change the text's
    // width and look); serif from DejaVu
    let mono_name = mono_p.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let mono_bold = if mono_name.starts_with("JetBrainsMono") {
        pick(dir, "JetBrainsMono-Bold.ttf", &["jetbrainsmono", "bold"], &["italic", "extrabold", "semibold"])
    } else if mono.is_some() {
        pick(dir, "DejaVuSansMono-Bold.ttf", &["dejavusansmono", "bold"], &["oblique", "italic"])
    } else {
        None
    }
    .and_then(|p| load(&p));
    let serif = pick(dir, "DejaVuSerif.ttf", &["dejavuserif"], &["bold", "italic", "condensed"]).and_then(|p| load(&p));
    let serif_bold = if serif.is_some() { pick(dir, "DejaVuSerif-Bold.ttf", &["dejavuserif", "bold"], &["italic", "condensed"]).and_then(|p| load(&p)) } else { None };
    let sans_name = sans_p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let wide = if sans_name == "DejaVuSans.ttf" {
        None
    } else {
        pick(dir, "DejaVuSans.ttf", &["dejavusans"], &["mono", "bold", "oblique", "condensed", "light"]).and_then(|p| load(&p))
    };
    let emoji_path = pick(dir, "NotoColorEmoji.ttf", &["emoji"], &[]);
    let desc = format!(
        "fonts: {} (title {}, mono {}{}, serif {}, emoji {})",
        sans_p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
        if bold.is_some() { "bold" } else { "regular" },
        if mono.is_some() { "own" } else { "sans" },
        if mono_bold.is_some() { " with bold" } else { "" },
        if serif.is_some() { if serif_bold.is_some() { "own with bold" } else { "own" } } else { "sans" },
        if emoji_path.is_some() { "colour" } else { "none" }
    );
    let faces = Faces { sans, bold, mono, mono_bold, serif, serif_bold, wide, emoji_path, emoji: std::sync::OnceLock::new() };
    *FACES.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::sync::Arc::new(faces));
    LOADS.fetch_add(1, std::sync::atomic::Ordering::Release);
    Ok(desc)
}

pub fn active() -> bool {
    with_sys(|s| s.is_some())
}

fn atlas(st: Style) -> &'static font::Font {
    match st {
        Style::Title => &font::TITLE,
        Style::Ui => &font::UI,
        Style::Small | Style::Mono => &font::SMALL,
        Style::Px(_, s) if s >= 30 => &font::TITLE,
        Style::Px(_, s) if s >= 18 => &font::UI,
        Style::Px(_, _) => &font::SMALL,
        Style::Fr(..) if size_of(st) >= 30 => &font::TITLE,
        Style::Fr(..) if size_of(st) >= 18 => &font::UI,
        Style::Fr(..) => &font::SMALL,
    }
}

/// A style at its size now: the named styles' sizes follow the screen's density (dp), which
/// changes when the monitor becomes the screen or a monitor's copy is drawn; the tables keep
/// glyphs and metrics by the size they were made at.
fn sized(st: Style) -> Style {
    match st {
        Style::Px(..) | Style::Fr(..) => st,
        _ => Style::Px(kind_of(st), size_of(st) as u16),
    }
}

/// (ascent, line height, descent) of a style, from its first face.
fn metrics(sys: &mut Sys, st: Style) -> (i64, i64, i64) {
    let st = sized(st);
    if let Some(m) = sys.metrics.get(&st) {
        return *m;
    }
    let m = {
        let faces = order(&sys.f, st);
        let size = size64_of(st) as f64 / 64.0;
        let (mut a, mut d, l) = ttf::line_metrics(faces[0].1, size);
        // a page's face as Chromium on Linux takes it where glyphs are placed between pixels (any
        // scale above 1): a descent rounded down borrows a pixel from the ascent, so the letters'
        // tails are not cut off (FontMetrics::AscentDescentWithHacks); its line no taller
        let f = faces[0].1;
        if matches!(st, Style::Fr(..)) && crate::layout::sc() > 1.0 && (d as f64) < -(f.descent as f64) * (size / f.upem as f64) && a >= 1 {
            a -= 1;
            d += 1;
        }
        (a, l, d)
    };
    sys.metrics.insert(st, m);
    m
}

/// What a text field is sized by, from a style's first face (the HTML standard's "converting a
/// character width to pixels"): its average character width (OS/2), the reach of all its glyphs'
/// bounds (head) and the advance of "0" (CSS's ch), each in ems. None without faces. Model:
/// field_metrics.
pub fn field_metrics(st: Style) -> Option<(f64, f64, f64)> {
    with_sys(|b| {
        let sys = b?;
        let faces = order(&sys.f, st);
        let f = faces.first()?.1;
        let u = f.upem as f64;
        let zero = f.glyph_index('0' as u32).ok().and_then(|g| f.advance(g).ok()).unwrap_or(0) as f64;
        Some((f.avg_w.max(0) as f64 / u, (f.x_max as f64 - f.x_min as f64) / u, zero / u))
    })
}

/// Faces to try for a style, in order, each with its number (Faces::by_id).
fn order(sys: &Faces, st: Style) -> Vec<(u8, &Face)> {
    let ids: &[u8] = match kind_of(st) & 7 {
        1 => &[1, 0],
        2 => &[2, 0],
        3 => &[3, 2, 0],
        4 => &[4, 0, 2],
        5 => &[5, 4, 1, 0],
        _ => &[0, 2],
    };
    let mut v: Vec<(u8, &Face)> = ids.iter().filter_map(|i| sys.by_id(*i).map(|f| (*i, f))).collect();
    if let Some(w) = sys.wide.as_ref() {
        v.push((6, w));
    }
    v
}

fn emoji_glyph(sys: &Faces, st: Style, ch: char) -> Option<Glyph> {
    let em = sys.emoji()?;
    let gid = em.face.glyph_index(ch as u32).ok()?;
    if gid == 0 {
        return None;
    }
    let img = em.render(gid, size_of(st))?;
    Some(Glyph { w: img.w, h: img.h, left: img.left, top: img.top, adv: img.adv, adv64: img.adv * 64, face: EMOJI, gid: 0, cov: Vec::new(), color: Some(img.px) })
}

/// units x size64 / upem, the nearest 64th (halves up)
fn at_size(units: i64, size64: u32, upem: u16) -> i64 {
    (2 * units * size64 as i64 + upem as i64).div_euclid(2 * upem as i64)
}

fn make(sys: &Faces, st: Style, ch: char, pref: bool, phase: u8) -> Glyph {
    if pref {
        if let Some(g) = emoji_glyph(sys, st, ch) {
            return g;
        }
    }
    let size = size_of(st);
    let faces = order(sys, st);
    let mut chosen: Option<(u8, &Face, u32)> = None;
    for (id, f) in faces.iter() {
        let g = f.glyph_index(ch as u32).unwrap_or(0);
        if g != 0 {
            chosen = Some((*id, *f, g));
            break;
        }
    }
    if chosen.is_none() {
        if let Some(g) = emoji_glyph(sys, st, ch) {
            return g;
        }
    }
    let (id, face, gid) = chosen.unwrap_or((faces[0].0, faces[0].1, 0));
    render(face, id, gid, st, phase).unwrap_or(Glyph { w: 0, h: 0, left: 0, top: 0, adv: (size / 2) as i64, adv64: (size / 2) as i64 * 64, face: EMOJI, gid: 0, cov: Vec::new(), color: None })
}

/// A face's glyph drawn at a style's size (a page's a quarter of a pixel at a time).
fn render(face: &Face, id: u8, gid: u32, st: Style, phase: u8) -> Option<Glyph> {
    let size64 = size64_of(st);
    let skew = if kind_of(st) & ITALIC != 0 { SKEW } else { 0.0 };
    let frac = matches!(st, Style::Fr(..));
    let dx = if frac { phase as f64 * 0.25 } else { 0.0 };
    let b = ttf::glyph_bitmap_sk(face, gid, size64 as f64 / 64.0, skew, dx).ok()?;
    let adv64 = if frac { at_size(b.units as i64, size64, face.upem) } else { b.adv * 64 };
    Some(Glyph { w: b.w, h: b.h, left: b.left, top: b.top, adv: b.adv, adv64, face: id, gid, cov: b.cov, color: None })
}

fn glyph<'a>(sys: &'a mut Sys, st: Style, ch: char, pref: bool, phase: u8) -> &'a Glyph {
    let st = sized(st);
    let Sys { f, cache, .. } = sys;
    cache.entry((st, ch, pref, phase)).or_insert_with(|| make(f, st, ch, pref, phase))
}

/// A glyph by its number in a face (a ligature's).
fn gglyph<'a>(sys: &'a mut Sys, st: Style, id: u8, gid: u32, phase: u8) -> &'a Glyph {
    let Sys { f, gcache, .. } = sys;
    gcache.entry((st, id, gid, phase)).or_insert_with(|| {
        let size = size_of(st);
        f.by_id(id).and_then(|face| render(face, id, gid, st, phase)).unwrap_or(Glyph { w: 0, h: 0, left: 0, top: 0, adv: (size / 2) as i64, adv64: (size / 2) as i64 * 64, face: EMOJI, gid: 0, cov: Vec::new(), color: None })
    })
}

/// A combining mark (accents written after their letter): no advance of its own, drawn over
/// the letter before it, as a browser places one.
fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x300..=0x36F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// A glyph of a page's text as a browser sets it.
struct Set {
    /// the character it starts at, and whether that asked for the colour face
    ch: char,
    pref: bool,
    /// the character it ends at (a ligature's last), and how many characters it takes
    last: char,
    n: i64,
    face: u8,
    gid: u32,
    /// a ligature (drawn by its glyph number)
    lig: bool,
    /// its advance, the kerning before it, and how far left of the pen it is drawn (a combining
    /// mark's own advance: over the letter before it), in 64ths of a px
    adv64: i64,
    kern: i64,
    back64: i64,
}

/// A page's text (Style::Fr) as glyphs: each character's glyph from the first face that has it,
/// combining marks over their letters, the faces' standard ligatures (not with letter-spacing,
/// as a browser leaves them out then), and the kerning between glyphs.
fn shape(sys: &mut Sys, st: Style, s: &str, liga: bool) -> Vec<Set> {
    let mut v: Vec<Set> = Vec::new();
    each_unit(s, |c, pref| {
        let (face, gid, adv64) = {
            let g = glyph(sys, st, c, pref, 0);
            (g.face, g.gid, g.adv64)
        };
        let mark = is_mark(c) && face != EMOJI;
        v.push(Set { ch: c, pref, last: c, n: 1, face, gid, lig: false, adv64: if mark { 0 } else { adv64 }, kern: 0, back64: if mark { adv64 } else { 0 } });
    });
    if liga && v.len() > 1 {
        let size64 = size64_of(st);
        let most = (0..7u8).filter_map(|i| sys.f.by_id(i)).map(|f| f.liga_lookups()).max().unwrap_or(0);
        for l in 0..most {
            let mut i = 0;
            while i + 1 < v.len() {
                let id = v[i].face;
                let Some(face) = sys.f.by_id(id) else {
                    i += 1;
                    continue;
                };
                let gs: Vec<u32> = v[i..].iter().take(8).take_while(|g| g.face == id).map(|g| g.gid).collect();
                if let Some((lg, n)) = face.ligature(l, &gs) {
                    if n >= 2 && n <= gs.len() {
                        let adv64 = face.advance(lg).map(|u| at_size(u as i64, size64, face.upem)).unwrap_or(0);
                        let last = v[i + n - 1].last;
                        let chars: i64 = v[i..i + n].iter().map(|g| g.n).sum();
                        v[i] = Set { ch: v[i].ch, pref: false, last, n: chars, face: id, gid: lg, lig: true, adv64, kern: 0, back64: 0 };
                        v.drain(i + 1..i + n);
                    }
                }
                i += 1;
            }
        }
    }
    for i in 1..v.len() {
        if kerned(v[i - 1].last, v[i].ch) {
            let (a, b) = ((v[i - 1].face, v[i - 1].gid), (v[i].face, v[i].gid));
            v[i].kern = kern64(sys, st, a, b);
        }
    }
    v
}

/// Whether two characters next to each other are kerned: inside a word, never across a space
/// (where a line may break: a text's words then add up to the whole; after a hyphen, where a
/// line may break too, the piece after it is kerned to the one before on one line: join_kern).
fn kerned(a: char, b: char) -> bool {
    let spacey = |c: char| c == ' ' || c == '\u{a0}' || ('\u{2000}'..='\u{200b}').contains(&c) || c == '\u{202f}' || c == '\u{205f}' || c == '\u{3000}';
    !(spacey(a) || spacey(b))
}

/// The kerning (64ths of a px) between the end of one piece of a page's word and the start of
/// the next on the same line (a word broken after its hyphen: a browser kerns across the break
/// when both pieces are on one line).
pub fn join_kern(a: &str, b: &str, st: Style) -> i64 {
    if !matches!(st, Style::Fr(..)) {
        return 0;
    }
    let (mut ca, mut cb) = (None, None);
    each_unit(a, |c, pref| ca = Some((c, pref)));
    each_unit(b, |c, pref| {
        if cb.is_none() {
            cb = Some((c, pref));
        }
    });
    let (Some((ca, pa)), Some((cb, pb))) = (ca, cb) else { return 0 };
    if !kerned(ca, cb) {
        return 0;
    }
    with_sys(|b| match b {
        Some(sys) => {
            let ga = {
                let g = glyph(sys, st, ca, pa, 0);
                (g.face, g.gid)
            };
            let gb = {
                let g = glyph(sys, st, cb, pb, 0);
                (g.face, g.gid)
            };
            kern64(sys, st, ga, gb)
        }
        None => 0,
    })
}

/// The kerning in 64ths of a px between two glyphs of a page's text (none across faces).
fn kern64(sys: &mut Sys, st: Style, a: (u8, u32), b: (u8, u32)) -> i64 {
    if !matches!(st, Style::Fr(..)) || a.0 != b.0 || a.0 == EMOJI {
        return 0;
    }
    let Some(face) = sys.f.by_id(a.0) else { return 0 };
    let upem = face.upem;
    let units = match sys.kerns.get(&(a.0, a.1, b.1)) {
        Some(k) => *k,
        None => {
            let k = face.kern(a.1, b.1);
            sys.kerns.insert((a.0, a.1, b.1), k);
            k
        }
    };
    if units == 0 {
        return 0;
    }
    at_size(units as i64, size64_of(st), upem)
}

/// (character, prefers emoji) for each drawn character, in order: line breaks, tabs, joiners,
/// variation selectors and skin-tone modifiers draw nothing. Emoji-by-default characters,
/// or any followed by U+FE0F, ask for the colour face; U+FE0E after one asks for text.
fn each_unit(s: &str, mut f: impl FnMut(char, bool)) {
    let mut it = s.chars().peekable();
    while let Some(ch) = it.next() {
        if skip(ch) || emoji::zero_width(ch as u32) {
            continue;
        }
        let nxt = it.peek().copied().unwrap_or('\0');
        f(ch, nxt == '\u{FE0F}' || (emoji::emoji_default(ch as u32) && nxt != '\u{FE0E}'));
    }
}

fn skip(c: char) -> bool {
    c == '\r' || c == '\n' || c == '\t'
}

pub fn ascent(st: Style) -> i32 {
    with_sys(|s| match s {
        Some(sys) => metrics(sys, st).0 as i32,
        None => atlas(st).ascent as i32,
    })
}

pub fn line_h(st: Style) -> i32 {
    with_sys(|s| match s {
        Some(sys) => metrics(sys, st).1 as i32,
        None => atlas(st).line_h as i32,
    })
}

/// How far the face reaches below the baseline (its line gap not counted).
pub fn descent(st: Style) -> i32 {
    with_sys(|s| match s {
        Some(sys) => metrics(sys, st).2 as i32,
        None => atlas(st).line_h as i32 - atlas(st).ascent as i32,
    })
}

pub fn width(s: &str, st: Style) -> i32 {
    if matches!(st, Style::Fr(..)) {
        return ceil64(width64(s, st, 0));
    }
    with_sys(|b| {
        match b {
            Some(sys) => {
                let mut w: i64 = 0;
                each_unit(s, |c, pref| w += glyph(sys, st, c, pref, 0).adv);
                w as i32
            }
            None => {
                let f = atlas(st);
                let mut w = 0i32;
                for ch in crate::gfx::chars(s) {
                    w += f.glyph(ch).adv as i32;
                }
                w
            }
        }
    })
}

/// Letter-spacing (in 64ths of a pixel) after the first n characters: rounded once over
/// them all, so it does not drift.
pub fn spacing(n: usize, ls64: i32) -> i32 {
    (n as i64 * ls64 as i64 + 32).div_euclid(64) as i32
}

/// The drawn characters of s (what letter-spacing goes after).
pub fn count(s: &str) -> usize {
    if active() {
        let mut n = 0;
        each_unit(s, |_, _| n += 1);
        n
    } else {
        crate::gfx::chars(s).len()
    }
}

/// width in 64ths of a pixel with letter-spacing (64ths) after every character: exact, so the
/// widths of the pieces of a text add up to the width of the whole
pub fn width64(s: &str, st: Style, ls64: i32) -> i64 {
    if !matches!(st, Style::Fr(..)) {
        return width(s, st) as i64 * 64 + if ls64 != 0 { count(s) as i64 * ls64 as i64 } else { 0 };
    }
    with_sys(|b| match b {
        Some(sys) => {
            let set = shape(sys, st, s, ls64 == 0);
            let n: i64 = set.iter().map(|g| g.n).sum();
            set.iter().map(|g| g.kern + g.adv64).sum::<i64>() + n * ls64 as i64
        }
        None => {
            let f = atlas(st);
            crate::gfx::chars(s).iter().map(|ch| f.glyph(*ch).adv as i64 * 64 + ls64 as i64).sum()
        }
    })
}

/// 64ths of a pixel to whole pixels, rounded up (what fits in a box that wide)
pub fn ceil64(v: i64) -> i32 {
    (v + 63).div_euclid(64) as i32
}

/// 64ths of a pixel to the nearest whole pixel
pub fn round64(v: i64) -> i32 {
    (v + 32).div_euclid(64) as i32
}

/// width with letter-spacing (64ths of a pixel) after every character, as a browser adds it
pub fn width_ls(s: &str, st: Style, ls64: i32) -> i32 {
    if matches!(st, Style::Fr(..)) {
        return round64(width64(s, st, ls64));
    }
    if ls64 == 0 {
        return width(s, st);
    }
    width(s, st) + spacing(count(s), ls64)
}

/// Draw s with its line box's top at y. Returns the advance.
pub fn draw(cv: &mut Canvas, s: &str, x: i32, y: i32, st: Style, c: u32) -> i32 {
    draw_ls(cv, s, x, y, st, c, 0)
}

/// Where one glyph of a text goes: its pen (whole px), its quarter of a pixel, and which glyph.
struct Put {
    pen: i64,
    phase: u8,
    lig: bool,
    face: u8,
    gid: u32,
    ch: char,
    pref: bool,
}

/// Where each glyph of s goes drawn from x: the k-th character at the advances (and kerning)
/// before it plus the spacing after k characters, in 64ths of a px (a page's text to a quarter
/// of a pixel); and the advance of the whole.
fn puts(sys: &mut Sys, s: &str, x: i32, st: Style, ls64: i32) -> (Vec<Put>, i32) {
    puts64(sys, s, x as i64 * 64, st, ls64)
}

/// puts from x64 (64ths of a px)
fn puts64(sys: &mut Sys, s: &str, x64: i64, st: Style, ls64: i32) -> (Vec<Put>, i32) {
    let frac = matches!(st, Style::Fr(..));
    let mut pen64 = x64;
    let mut k: i64 = 0;
    let set: Vec<Set> = if frac {
        shape(sys, st, s, ls64 == 0)
    } else {
        let mut v = Vec::new();
        each_unit(s, |c, pref| v.push(Set { ch: c, pref, last: c, n: 1, face: 0, gid: 0, lig: false, adv64: 0, kern: 0, back64: 0 }));
        v
    };
    let mut out = Vec::with_capacity(set.len());
    for sg in set.iter() {
        pen64 += sg.kern;
        let at64 = pen64 + k * ls64 as i64 - sg.back64;
        k += sg.n;
        let (pen, phase) = if frac {
            let q = (at64 + 8).div_euclid(16);
            (q.div_euclid(4), q.rem_euclid(4) as u8)
        } else {
            ((at64 + 32).div_euclid(64), 0)
        };
        out.push(Put { pen, phase, lig: sg.lig, face: sg.face, gid: sg.gid, ch: sg.ch, pref: sg.pref });
        pen64 += if frac { sg.adv64 } else { glyph(sys, st, sg.ch, sg.pref, 0).adv64 };
    }
    (out, round64(pen64 - x64 + k * ls64 as i64))
}

/// A browser's text gamma (Skia's mask gamma, as Chromium sets it on Linux: contrast 0.2, gamma
/// 1.2 for the paint and the screen): tables of a glyph's coverage as drawn, one for each of 8
/// luminances of the text's colour. Light words on dark come out fuller at their edges (a
/// coverage of a half draws as 0.56), dark words on light about as they are. Model:
/// gamma_tables.
fn gamma_tables() -> &'static [[u8; 256]; 8] {
    static T: std::sync::OnceLock<[[u8; 256]; 8]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [[0u8; 256]; 8];
        for (k, tab) in t.iter_mut().enumerate() {
            let src = ((k << 5) | (k << 2) | (k >> 1)) as f64 / 255.0;
            let lin_src = src.powf(1.2);
            let dst = 1.0 - src;
            let lin_dst = dst.powf(1.2);
            // the contrast fades out as the colour comes to white
            let adj = 0.2 * lin_dst;
            for (i, v) in tab.iter_mut().enumerate() {
                let raw = i as f64 / 255.0;
                let srca = raw + (1.0 - raw) * adj * raw;
                let r = if (src - dst).abs() < 1.0 / 256.0 {
                    srca
                } else {
                    // what the blend should give at the screen's gamma, over a guess of what
                    // the words stand on (the colour's opposite), undone through the blend
                    let lin_out = lin_src * srca + (1.0 - srca) * lin_dst;
                    (lin_out.powf(1.0 / 1.2) - dst) / (src - dst)
                };
                *v = (255.0 * r + 0.5).floor().clamp(0.0, 255.0) as u8;
            }
        }
        t
    })
}

/// The text gamma table for words in colour c: its luminance at gamma 1.2, to 3 bits.
pub fn gamma_for(c: u32) -> &'static [u8; 256] {
    let ch = |v: u32| ((v & 255) as f64 / 255.0).powf(1.2);
    let luma = ch(c >> 16) * 0.2126 + ch(c >> 8) * 0.7152 + ch(c) * 0.0722;
    let lum = (luma.powf(1.0 / 1.2) * 255.0 + 0.5).floor().clamp(0.0, 255.0) as usize;
    &gamma_tables()[lum >> 5]
}

/// draw with letter-spacing (64ths of a pixel) after every character
pub fn draw_ls(cv: &mut Canvas, s: &str, x: i32, y: i32, st: Style, c: u32, ls64: i32) -> i32 {
    draw_ls_a(cv, s, x, y, st, c, ls64, 255)
}

/// draw_ls in a see-through colour, alpha of 255 as solid: each glyph's coverage times it, as
/// Skia blends a mask in a translucent paint (the face's gamma from the colour itself), over what
/// is already drawn. Model: nfe_model.Canvas.text.
#[allow(clippy::too_many_arguments)]
pub fn draw_ls_a(cv: &mut Canvas, s: &str, x: i32, y: i32, st: Style, c: u32, ls64: i32, alpha: u32) -> i32 {
    let k = alpha.min(255) + 1;
    with_sys(|b| {
        match b {
            Some(sys) => {
                let base = y as i64 + metrics(sys, st).0;
                let lut = gamma_for(c);
                let (ps, adv) = puts(sys, s, x, st, ls64);
                for p in ps.iter() {
                    let pen = p.pen;
                    let g = if p.lig { gglyph(sys, st, p.face, p.gid, p.phase) } else { glyph(sys, st, p.ch, p.pref, p.phase) };
                    if let Some(col) = g.color.as_ref() {
                        for row in 0..g.h {
                            for cl in 0..g.w {
                                let i = (row * g.w + cl) * 4;
                                if col[i + 3] != 0 {
                                    let px = (pen + g.left + cl as i64) as i32;
                                    let py = (base + g.top + row as i64) as i32;
                                    let m = |v: u8| (v as u32 * k) >> 8;
                                    cv.blend_pm(px, py, m(col[i]), m(col[i + 1]), m(col[i + 2]), m(col[i + 3]));
                                }
                            }
                        }
                    } else {
                        for row in 0..g.h {
                            for col in 0..g.w {
                                let a = (lut[g.cov[row * g.w + col] as usize] as u32 * k) >> 8;
                                if a != 0 {
                                    cv.blend((pen + g.left + col as i64) as i32, (base + g.top + row as i64) as i32, c, a);
                                }
                            }
                        }
                    }
                }
                adv
            }
            None => cv.text_atlas(s, x, y, atlas(st), c) + spacing(crate::gfx::chars(s).len(), ls64),
        }
    })
}

/// How far a browser's blur of a mask (Skia's SkMaskBlurFilter) by a Gaussian of sigma device
/// px reaches on each side: none for a sigma of a third of a pixel or less.
pub fn blur_reach(sigma: f64) -> usize {
    if 3.0 * sigma <= 1.0 {
        0
    } else if sigma < 2.0 {
        gauss_factors(sigma).len() - 1
    } else {
        plan_gauss(sigma).1
    }
}

/// The discrete Gaussian of a sigma under 2 (Skia's SkGaussFilter, after Lindeberg): its factors
/// from the middle out, each besselI_n(sigma^2) / e^(sigma^2), up to the first of 1% or less
/// (left out), made to add up to one.
fn gauss_factors(sigma: f64) -> Vec<f64> {
    let var = sigma * sigma;
    let i0 = |t: f64| {
        let q = t * t / 4.0;
        let (mut sum, mut factor, mut k) = (1.0, 1.0, 1.0);
        while factor > 1.0 / 1_000_000.0 {
            factor *= q / (k * k);
            sum += factor;
            k += 1.0;
        }
        sum
    };
    let i1 = |t: f64| {
        let q = t * t / 4.0;
        let mut sum = t / 2.0;
        let (mut factor, mut k) = (sum, 1.0);
        while factor > 1.0 / 1_000_000.0 {
            factor *= q / (k * (k + 1.0));
            sum += factor;
            k += 1.0;
        }
        sum
    };
    let d = var.exp();
    let mut b = vec![i0(var), i1(var)];
    let mut g = vec![b[0] / d, b[1] / d];
    let mut n = 1;
    while g[n] > 1.0 / 100.0 && n < 8 {
        let next = -(2.0 * n as f64 / var) * b[n] + b[n - 1];
        b.push(next);
        g.push(next / d);
        n += 1;
    }
    g.truncate(n);
    let mut sum = 0.0;
    for i in (1..n).rev() {
        sum += 2.0 * g[i];
    }
    sum += g[0];
    for v in g.iter_mut() {
        *v /= sum;
    }
    let mut sum = 0.0;
    for i in (1..n).rev() {
        sum += 2.0 * g[i];
    }
    g[0] = 1.0 - sum;
    g
}

/// Skia's plan for a sigma of 2 or more (PlanGauss): three box sums at once over a window from
/// sigma (the third box a pixel wider when the window is even): the window, how far the three
/// reach, and 2^32 over what they add up to.
fn plan_gauss(sigma: f64) -> (usize, usize, u64) {
    let possible = (sigma * 3.0 * (2.0 * std::f64::consts::PI).sqrt() / 4.0 + 0.5).floor();
    let window = (possible as i64).max(1) as usize;
    let border = if window & 1 == 1 { 3 * ((window - 1) / 2) } else { 3 * (window / 2) - 1 };
    let w2 = (window * window) as u64;
    let w3 = w2 * window as u64;
    let divisor = if window & 1 == 1 { w3 } else { w3 + w2 };
    let weight = (1.0 / divisor as f64 * 4294967296.0).round() as u64;
    (window, border, weight)
}

/// One row or column of a mask blurred (mask_blur): the discrete Gaussian's factors in 16ths of
/// 16 bits (a sigma under 2), else the three box sums of `plan`, rounded once.
fn blur_line(src: &[u32], dst: &mut [u32], g: &[u64], plan: (usize, usize, u64), s0: &mut Vec<u64>, s1: &mut Vec<u64>) {
    let n = src.len();
    if !g.is_empty() {
        let r = g.len() - 1;
        for x in 0..n {
            let mut sum: u64 = 128;
            for j in x.saturating_sub(r)..=(x + r).min(n - 1) {
                let k = if j >= x { j - x } else { x - j };
                sum += ((src[j] as u64) << 8) * g[k] >> 16;
            }
            dst[x] = (sum >> 8) as u32;
        }
        return;
    }
    let (window, border, weight) = plan;
    let w2 = if window & 1 == 1 { window } else { window + 1 };
    let tn = n + border;
    s0.clear();
    s0.resize(tn, 0);
    s1.clear();
    s1.resize(tn, 0);
    let (mut a0, mut a1, mut a2) = (0u64, 0u64, 0u64);
    for t in 0..tn {
        if t < n {
            a0 += src[t] as u64;
        }
        if t >= window && t - window < n {
            a0 -= src[t - window] as u64;
        }
        s0[t] = a0;
        a1 += a0;
        if t >= window {
            a1 -= s0[t - window];
        }
        s1[t] = a1;
        a2 += a1;
        if t >= w2 {
            a2 -= s1[t - w2];
        }
        if t >= border {
            dst[t - border] = ((weight * a2 + (1u64 << 31)) >> 32) as u32;
        }
    }
}

/// A mask (w by h of 0..255, with room round it of blur_reach) blurred in place by a Gaussian of
/// sigma device px, as a browser blurs a glyph's shadow (Skia's SkMaskBlurFilter): across, then
/// down, each pass rounded to 0..255. Model: mask_blur.
pub fn mask_blur(m: &mut [u32], w: usize, h: usize, sigma: f64) {
    if 3.0 * sigma <= 1.0 || w == 0 || h == 0 {
        return;
    }
    let g: Vec<u64> = if sigma < 2.0 { gauss_factors(sigma).iter().map(|d| (d * 65536.0).round() as u64).collect() } else { Vec::new() };
    let plan = plan_gauss(sigma);
    let (mut s0, mut s1) = (Vec::new(), Vec::new());
    let mut line: Vec<u32> = vec![0; w.max(h)];
    let mut out: Vec<u32> = vec![0; w.max(h)];
    for y in 0..h {
        line[..w].copy_from_slice(&m[y * w..(y + 1) * w]);
        blur_line(&line[..w], &mut out[..w], &g, plan, &mut s0, &mut s1);
        m[y * w..(y + 1) * w].copy_from_slice(&out[..w]);
    }
    for x in 0..w {
        for y in 0..h {
            line[y] = m[y * w + x];
        }
        blur_line(&line[..h], &mut out[..h], &g, plan, &mut s0, &mut s1);
        for y in 0..h {
            m[y * w + x] = out[y];
        }
    }
}

/// A glyph's shadow: its mask blurred, from (left, top) of the glyph's pen and baseline.
struct Shade {
    w: usize,
    h: usize,
    left: i64,
    top: i64,
    m: Vec<u8>,
}

/// A text's shadow or glow (text-shadow), as a browser draws one: each glyph of the pieces (one
/// run on one line: text, x) placed as draw_ls places it but moved by ox64, oy64 (64ths of a px:
/// across to a quarter pixel, down to a pixel), its mask blurred by a Gaussian of half blur64,
/// and laid over the canvas glyph by glyph in colour c as solid as a of 255. Model: Canvas.glow.
#[allow(clippy::too_many_arguments)]
pub fn glow(cv: &mut Canvas, pieces: &[(&str, i32)], y: i32, st: Style, ls64: i32, ox64: i32, oy64: i32, blur64: i32, c: u32, a: u32) {
    with_sys(|b| {
        let Some(sys) = b else { return };
        let base = y as i64 + metrics(sys, st).0 + (oy64 as i64 + 32).div_euclid(64);
        let blur64 = blur64.max(0);
        let sigma = blur64 as f64 / 128.0;
        // a shadow not blurred is drawn as words are (with the text gamma of its colour); a
        // blurred one is not (a browser leaves the gamma out under a blur)
        let lut: Option<&[u8; 256]> = if blur64 == 0 { Some(gamma_for(c)) } else { None };
        for (s, x) in pieces.iter() {
            let (ps, _) = puts64(sys, s, *x as i64 * 64 + ox64 as i64, st, ls64);
            for p in ps.iter() {
                let key = (st, p.lig, p.face, p.gid, p.ch, p.pref, p.phase, blur64);
                if !sys.shades.contains_key(&key) {
                    let g = if p.lig { gglyph(sys, st, p.face, p.gid, p.phase) } else { glyph(sys, st, p.ch, p.pref, p.phase) };
                    let reach = if g.w == 0 || g.h == 0 { 0 } else { blur_reach(sigma) };
                    let (w, h) = (g.w + 2 * reach, g.h + 2 * reach);
                    let mut m: Vec<u32> = vec![0; w * h];
                    for row in 0..g.h {
                        for cl in 0..g.w {
                            m[(row + reach) * w + cl + reach] = match g.color.as_ref() {
                                Some(col) => col[(row * g.w + cl) * 4 + 3] as u32,
                                None => g.cov[row * g.w + cl] as u32,
                            };
                        }
                    }
                    let (left, top) = (g.left - reach as i64, g.top - reach as i64);
                    if w * h <= 4_000_000 {
                        mask_blur(&mut m, w, h, sigma);
                    }
                    if sys.shade_bytes + w * h > 8 << 20 {
                        sys.shades.clear();
                        sys.shade_bytes = 0;
                    }
                    sys.shade_bytes += w * h;
                    sys.shades.insert(key, std::rc::Rc::new(Shade { w, h, left, top, m: m.iter().map(|v| *v as u8).collect() }));
                }
                let Some(sh) = sys.shades.get(&key).cloned() else { continue };
                for yy in 0..sh.h {
                    for xx in 0..sh.w {
                        let v = sh.m[yy * sh.w + xx];
                        let v = match lut {
                            Some(t) => t[v as usize] as u32,
                            None => v as u32,
                        };
                        if v == 0 {
                            continue;
                        }
                        let al = (v * a + 127) / 255;
                        if al != 0 {
                            cv.blend((p.pen + sh.left + xx as i64) as i32, (base + sh.top + yy as i64) as i32, c, al);
                        }
                    }
                }
            }
        }
    })
}

/// Whether a line may break after chars[i]: a hyphen with a letter or digit on each side
/// (well-known, 2026-11-02), as a browser breaks; ASCII letters and digits only, as the
/// reference does.
pub fn breaks_after(chars: &[char], i: usize) -> bool {
    chars[i] == '-' && i > 0 && i + 1 < chars.len() && chars[i - 1].is_ascii_alphanumeric() && chars[i + 1].is_ascii_alphanumeric()
}

/// A word in the pieces a line may break it into (after its hyphens).
pub fn hyphen_pieces(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    for i in 0..chars.len() {
        cur.push(chars[i]);
        if breaks_after(&chars, i) {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
}

/// Text widths against a browser's (fixtures/text/widths.tsv: each line a kind, a size in CSS px,
/// the width Chromium laid it out at, and the text): each set as a page's text at that size,
/// within half a 64th of a px a glyph (each glyph's advance is kept to the nearest 64th) and a
/// 64th (the browser rounds its width up to one). Returns (lines checked, failures, the furthest
/// off in px).
pub fn check(path: &str) -> (usize, Vec<String>, f64) {
    let data = match std::fs::read_to_string(path) {
        Ok(d) => d,
        Err(e) => return (0, vec![format!("{}: {}", path, e)], 0.0),
    };
    let (mut n, mut bad, mut most) = (0usize, Vec::new(), 0.0f64);
    for line in data.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.splitn(4, '\t').collect();
        let (Some(k), Some(sz), Some(w), Some(t)) = (f.first().and_then(|v| v.parse::<u8>().ok()), f.get(1).and_then(|v| v.parse::<u16>().ok()), f.get(2).and_then(|v| v.parse::<f64>().ok()), f.get(3)) else {
            bad.push(format!("not a width line: {}", line));
            continue;
        };
        n += 1;
        let ours = width64(t, Style::Fr(k, sz * 64), 0) as f64 / 64.0;
        let tol = (count(t) as f64 + 2.0) / 128.0;
        let d = (ours - w).abs();
        most = most.max(d);
        if d > tol {
            bad.push(format!("{} at {} px (kind {}): the browser {:.4} px, the engine {:.4}", t, sz, k, w, ours));
        }
    }
    (n, bad, most)
}
