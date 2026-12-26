//! The app's own images (PNG) on native screens: fetched once by the client, decoded with
//! pngdec, scaled to fit with the same box filter as emoji, drawn premultiplied. Sources are
//! the app's local paths; the PC checks read the same files from a folder (HOM3_IMAGES).
//! Model: nfe_model.py (Images).

use std::collections::HashMap;

use crate::emoji::box_scale;
use crate::gfx::Canvas;
use crate::jpegdec;
use crate::pngdec;

/// PNG or baseline JPEG, by the file's first bytes.
pub fn decode_any(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        jpegdec::decode(bytes).ok()
    } else {
        pngdec::decode(bytes).ok()
    }
}

pub const MAX_IMAGE_H: i32 = 480;
pub const MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;
/// The pictures the app makes, decoded: how much is kept at most, and for how long one is good when
/// another page opens.
const MADE_BYTES: usize = 64 * 1024 * 1024;
const MADE_AGE_S: u64 = 60;

enum Img {
    Pending,
    Failed,
    Loaded { w: usize, h: usize, rgba: Vec<u8> },
}

/// A picture the app makes (a cover, an icon: an address that is no file of its static folder),
/// asked for by a page's layout: when it was asked for, and when a page last had it.
struct Made {
    asked: std::time::Instant,
    used: std::time::Instant,
}

struct Sys {
    imgs: HashMap<String, Img>,
    made: HashMap<String, Made>,
    scaled: HashMap<(String, i32, i32), Vec<u8>>,
    folder: Option<String>,
}

/// The pictures fetched for pages, shared by the threads that lay pages out and draw them.
static SYS: std::sync::Mutex<Option<Sys>> = std::sync::Mutex::new(None);

/// The store, made on first use (a lock poisoned by a panic elsewhere is taken as it is).
fn with_sys<R>(f: impl FnOnce(&mut Sys) -> R) -> R {
    let mut g = match SYS.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let sys = g.get_or_insert_with(|| Sys { imgs: HashMap::new(), made: HashMap::new(), scaled: HashMap::new(), folder: None });
    f(sys)
}

/// PC checks: images are read from this folder by the source's file name, not fetched.
pub fn set_folder(dir: &str) {
    with_sys(|s| s.folder = Some(dir.to_string()));
}

fn from_folder(folder: &str, src: &str) -> Img {
    let name = src.split('?').next().unwrap_or("").rsplit('/').next().unwrap_or("");
    if name.is_empty() || name.contains("..") {
        return Img::Failed;
    }
    match std::fs::read(std::path::Path::new(folder).join(name)) {
        Ok(bytes) if bytes.len() <= MAX_SOURCE_BYTES => match decode_any(&bytes) {
            Some((w, h, rgba)) => Img::Loaded { w, h, rgba },
            None => Img::Failed,
        },
        _ => Img::Failed,
    }
}

/// Natural size if loaded; registers an unknown source as wanted.
pub fn size(src: &str) -> Option<(usize, usize)> {
    with_sys(|sys| {
        let known: Option<Option<(usize, usize)>> = match sys.imgs.get(src) {
            Some(Img::Loaded { w, h, .. }) => Some(Some((*w, *h))),
            Some(_) => Some(None),
            None => None,
        };
        if let Some(k) = known {
            return k;
        }
        let v = match sys.folder.clone() {
            Some(dir) => from_folder(&dir, src),
            None => Img::Pending,
        };
        let out = match &v {
            Img::Loaded { w, h, .. } => Some((*w, *h)),
            _ => None,
        };
        sys.imgs.insert(src.to_string(), v);
        out
    })
}

pub fn failed(src: &str) -> bool {
    with_sys(|s| matches!(s.imgs.get(src), Some(Img::Failed)))
}

/// A picture the app makes, for a page's layout: None while it is on its way (asked for now, the
/// first time), else the picture, or none when there is none there.
pub fn picture(src: &str) -> Option<Option<(usize, usize, Vec<u8>)>> {
    let now = std::time::Instant::now();
    with_sys(|s| {
        let m = s.made.entry(src.to_string()).or_insert(Made { asked: now, used: now });
        m.used = now;
        match s.imgs.get(src) {
            Some(Img::Loaded { w, h, rgba }) => Some(Some((*w, *h, rgba.clone()))),
            Some(Img::Failed) => Some(None),
            Some(Img::Pending) => None,
            None => {
                let v = match s.folder.clone() {
                    Some(dir) => from_folder(&dir, src),
                    None => Img::Pending,
                };
                let out = match &v {
                    Img::Loaded { w, h, rgba } => Some(Some((*w, *h, rgba.clone()))),
                    Img::Failed => Some(None),
                    Img::Pending => None,
                };
                s.imgs.insert(src.to_string(), v);
                out
            }
        }
    })
}

static MADE_IN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Changes when a picture a page's layout asked for has come (or is not there): the page is laid
/// out again with it.
pub fn pictures_in() -> u64 {
    MADE_IN.load(std::sync::atomic::Ordering::Relaxed)
}

/// A picture the app makes has come or failed: a page waits for it; and the ones no page has had
/// lately go when there is too much of them.
fn made_in(s: &mut Sys, src: &str) {
    if !s.made.contains_key(src) {
        return;
    }
    MADE_IN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let size = |s: &Sys, k: &str| match s.imgs.get(k) {
        Some(Img::Loaded { rgba, .. }) => rgba.len(),
        _ => 0,
    };
    let mut total: usize = s.made.keys().map(|k| size(s, k)).sum();
    if total <= MADE_BYTES {
        return;
    }
    let mut old: Vec<(std::time::Instant, String)> = s.made.iter().filter(|(k, m)| *k != src && m.used.elapsed().as_secs() >= 10).map(|(k, m)| (m.used, k.clone())).collect();
    old.sort();
    for (_, k) in old {
        if total <= MADE_BYTES {
            break;
        }
        total -= size(s, &k).min(total);
        s.made.remove(&k);
        s.imgs.remove(&k);
    }
}

/// Another page opens: the pictures the app made a while ago are asked for again when a page shows
/// them (they may have changed), and so are those that were not there.
pub fn forget_old() {
    with_sys(|s| {
        let gone: Vec<String> = s.made.iter().filter(|(k, m)| m.asked.elapsed().as_secs() >= MADE_AGE_S || matches!(s.imgs.get(*k), Some(Img::Failed))).map(|(k, _)| k.clone()).collect();
        for k in gone {
            s.made.remove(&k);
            s.imgs.remove(&k);
        }
    });
}

/// Whether a picture seen on screen has still to be fetched.
pub fn waiting() -> bool {
    with_sys(|s| s.imgs.values().any(|v| matches!(v, Img::Pending)))
}

/// Sources seen on screen that have not been fetched yet.
pub fn wanted() -> Vec<String> {
    with_sys(|s| s.imgs.iter().filter(|(_, v)| matches!(v, Img::Pending)).map(|(k, _)| k.clone()).collect())
}

/// The bytes of a source as fetched (or read from the images folder); decoded here.
static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Changes whenever an image arrives or fails (a frame that shows it must be redrawn).
pub fn generation() -> u64 {
    GEN.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn store(src: &str, bytes: &[u8]) {
    GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let decoded = if bytes.len() <= MAX_SOURCE_BYTES { decode_any(bytes) } else { None };
    with_sys(|sys| {
        let v = match decoded {
            Some((w, h, rgba)) => Img::Loaded { w, h, rgba },
            None => Img::Failed,
        };
        sys.imgs.insert(src.to_string(), v);
        made_in(sys, src);
    });
}

pub fn fail(src: &str) {
    GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    with_sys(|s| {
        s.imgs.insert(src.to_string(), Img::Failed);
        made_in(s, src);
    });
}

/// Fit a natural size into the column: width at most w (and the attribute width if given),
/// height at most MAX_IMAGE_H, aspect kept. Model: nfe_model.fit_image.
pub fn fit(sw: usize, sh: usize, aw: Option<i64>, ah: Option<i64>, w: i32) -> (i32, i32) {
    let (mut dw, mut dh): (i64, i64) = match (aw, ah) {
        (Some(a), Some(b)) if a > 0 && b > 0 => (a, b),
        (Some(a), None) if a > 0 => (a, (a * sh as i64 + sw as i64 / 2) / sw as i64),
        _ => (sw as i64, sh as i64),
    };
    if dw > w as i64 {
        dh = (dh * w as i64 + dw / 2) / dw;
        dw = w as i64;
    }
    if dh > MAX_IMAGE_H as i64 {
        dw = (dw * MAX_IMAGE_H as i64 + dh / 2) / dh;
        dh = MAX_IMAGE_H as i64;
    }
    (dw.max(1) as i32, dh.max(1) as i32)
}

/// Draw a loaded image scaled to dw x dh at (x, y).
pub fn draw(cv: &mut Canvas, src: &str, x: i32, y: i32, dw: i32, dh: i32) {
    with_sys(|sys| {
        let key = (src.to_string(), dw, dh);
        if !sys.scaled.contains_key(&key) {
            let px = match sys.imgs.get(src) {
                Some(Img::Loaded { w, h, rgba }) => box_scale(rgba, *w, *h, dw as usize, dh as usize),
                _ => return,
            };
            sys.scaled.insert(key.clone(), px);
        }
        let Some(px) = sys.scaled.get(&key) else { return };
        for row in 0..dh as usize {
            for col in 0..dw as usize {
                let i = (row * dw as usize + col) * 4;
                if px[i + 3] != 0 {
                    cv.blend_pm(x + col as i32, y + row as i32, px[i] as u32, px[i + 1] as u32, px[i + 2] as u32, px[i + 3] as u32);
                }
            }
        }
    })
}
