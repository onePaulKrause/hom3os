//! A start of HOM3 Linux on the whole machine that HOM3OS refused, kept on
//! the card for the start after it.
//!
//! When the machine cannot go over, linux.rs returns its reason and HOM3OS
//! restarts itself. On the serial console alone that reason is lost to whoever
//! has no cable: HOM3 Linux asked for, HOM3OS back, and nothing says why. So
//! the reason is written to one sector of HOM3OS's own
//! region of the card before that restart. The start after it reads the
//! sector: the reason is said on the console and shown on BOOT, and the next
//! start that does go over hands it to HOM3 Linux as one word of its command
//! line (its report carries the command line) and clears the sector.
//!
//! The sector lies AT_SECTORS after the vault record: past the read-ahead's
//! list (warm.rs), below the saved overlay. Magic, how many starts in a row
//! were refused, the reason's length and its text, a SHA-256 over all of it.
//! A sector that does not check out is no record. A card with no refusal on
//! record is not written by any of this.

use crate::sd::{self, Card};
use crate::sha256;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// Where the record lives: this many sectors after the vault record.
pub const AT_SECTORS: u64 = 1536;
/// The longest reason kept.
pub const TEXT_MAX: usize = 200;
const MAGIC: &[u8; 8] = b"H3LAST01";
// past the read-ahead's list, below the saved overlay
const _: () = assert!(AT_SECTORS >= crate::warm::END_SECTORS && AT_SECTORS < crate::overlay::OFFSET_SECTORS);

static COUNT: AtomicU32 = AtomicU32::new(0);
static LEN: AtomicUsize = AtomicUsize::new(0);
static mut TEXT: [u8; TEXT_MAX] = [0; TEXT_MAX];

// ---- pure (to "end pure"): no device is touched here, so a PC can run it
/// The record's sector: `count` starts refused in a row, the last one's
/// reason (cut at TEXT_MAX; anything but printable ASCII becomes '?': it is
/// shown on a screen and handed on in a command line).
pub fn build(count: u32, text: &[u8]) -> [u8; 512] {
    let mut b = [0u8; 512];
    b[..8].copy_from_slice(MAGIC);
    b[8..12].copy_from_slice(&count.to_le_bytes());
    let n = if text.len() > TEXT_MAX { TEXT_MAX } else { text.len() };
    b[12..14].copy_from_slice(&(n as u16).to_le_bytes());
    for i in 0..n {
        b[16 + i] = if text[i] >= 0x20 && text[i] < 0x7F { text[i] } else { b'?' };
    }
    let d = sha256::digest(&b[..480]);
    b[480..].copy_from_slice(&d);
    b
}

/// A sector read from the card: Some((count, the text's length)) when it is
/// a record whole and unchanged; the text is bytes 16.. of it.
pub fn check(b: &[u8; 512]) -> Option<(u32, usize)> {
    if &b[..8] != MAGIC {
        return None;
    }
    let d = sha256::digest(&b[..480]);
    if b[480..] != d {
        return None;
    }
    let count = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
    let n = u16::from_le_bytes([b[12], b[13]]) as usize;
    if n > TEXT_MAX {
        return None;
    }
    for i in 0..n {
        if b[16 + i] < 0x20 || b[16 + i] >= 0x7F {
            return None;
        }
    }
    Some((count, n))
}

/// The record as one word for HOM3 Linux's command line: " hom3os.refused="
/// the count, ':', then the reason with its letters, digits, '-' and '.'
/// kept and every run of anything else as one '_', at most 96 characters of
/// it. Returns the word's length (0 for a count of 0).
pub fn word(count: u32, text: &[u8], out: &mut [u8; 128]) -> usize {
    if count == 0 {
        return 0;
    }
    let head = b" hom3os.refused=";
    let mut n = 0;
    for &ch in head.iter() {
        out[n] = ch;
        n += 1;
    }
    // the count, in decimal
    let mut digits = [0u8; 10];
    let mut k = 0;
    let mut v = count;
    loop {
        digits[k] = b'0' + (v % 10) as u8;
        k += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    while k > 0 {
        k -= 1;
        out[n] = digits[k];
        n += 1;
    }
    out[n] = b':';
    n += 1;
    let start = n;
    let mut gap = false;
    for &ch in text.iter() {
        if n - start >= 96 {
            break;
        }
        let keep = ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'.';
        if keep {
            out[n] = ch;
            n += 1;
            gap = false;
        } else if !gap && n > start {
            out[n] = b'_';
            n += 1;
            gap = true;
        }
    }
    // no '_' left hanging at the end
    while n > start && out[n - 1] == b'_' {
        n -= 1;
    }
    n
}
// ---- end pure

fn to_words(b: &[u8; 512]) -> [u32; 128] {
    let mut s = [0u32; 128];
    for i in 0..128 {
        s[i] = u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
    }
    s
}

fn to_bytes(s: &[u32; 128]) -> [u8; 512] {
    let mut b = [0u8; 512];
    for i in 0..128 {
        b[4 * i..4 * i + 4].copy_from_slice(&s[i].to_le_bytes());
    }
    b
}

fn remember(count: u32, text: &[u8]) {
    let n = if text.len() > TEXT_MAX { TEXT_MAX } else { text.len() };
    unsafe {
        let p = core::ptr::addr_of_mut!(TEXT) as *mut u8;
        for i in 0..n {
            p.add(i).write_volatile(if text[i] >= 0x20 && text[i] < 0x7F { text[i] } else { b'?' });
        }
    }
    LEN.store(n, Ordering::Release);
    COUNT.store(count, Ordering::Release);
}

/// At the boot, once the card's region is known: a refusal on record is
/// taken into memory. One sector read; nothing written.
pub fn load(c: &Card, vault_lba: u64) {
    if vault_lba == 0 {
        return;
    }
    let mut s = [0u32; 128];
    if sd::read_block(c, vault_lba + AT_SECTORS, &mut s).is_err() {
        return;
    }
    let b = to_bytes(&s);
    if let Some((count, n)) = check(&b) {
        if count > 0 {
            remember(count, &b[16..16 + n]);
        }
    }
}

/// The refusal on record: how many starts in a row, and the last one's reason.
pub fn note() -> Option<(u32, &'static str)> {
    let count = COUNT.load(Ordering::Acquire);
    if count == 0 {
        return None;
    }
    let n = LEN.load(Ordering::Acquire);
    let t = unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(TEXT) as *const u8, n) };
    Some((count, core::str::from_utf8(t).unwrap_or("")))
}

/// A start was refused (main.rs, before HOM3OS restarts): one more in the
/// row, its reason, onto the card. True when the sector was written.
pub fn refused(c: &Card, vault_lba: u64, why: &str) -> bool {
    let count = COUNT.load(Ordering::Acquire).saturating_add(1);
    remember(count, why.as_bytes());
    if vault_lba == 0 {
        return false;
    }
    let b = build(count, why.as_bytes());
    sd::write_block(c, vault_lba + AT_SECTORS, &to_words(&b)).is_ok()
}

/// This start is going over (linux.rs, after its save): a refusal on record
/// is cleared on the card. Memory keeps it, for the word on the command
/// line and for a refusal that still follows. With nothing on record the
/// card is not written.
pub fn went_over(c: &Card, vault_lba: u64) {
    if COUNT.load(Ordering::Acquire) == 0 || vault_lba == 0 {
        return;
    }
    let b = build(0, b"");
    let _ = sd::write_block(c, vault_lba + AT_SECTORS, &to_words(&b));
}

/// The word for HOM3 Linux's command line (0 = nothing on record).
pub fn command_word(out: &mut [u8; 128]) -> usize {
    match note() {
        Some((count, text)) => word(count, text.as_bytes(), out),
        None => 0,
    }
}
