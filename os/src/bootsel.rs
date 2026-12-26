//! The next system to start: the boot menu's `default` line, changed in
//! place on the card. The card is made with extlinux.conf such that this line sits in
//! its first data sector and passes its place as
//! hom3os.bootsel=<card sector>:<byte in that sector>. U-Boot reads the file
//! at every start; HOM3OS only ever swaps "default hom3os" and
//! "default hom3li" (same length) there, after checking the bytes are one of
//! the two, and reads the sector back after writing.

use crate::sd;

const LEN: usize = 14;
const HOM3OS: &[u8; LEN] = b"default hom3os";
const LINUX: &[u8; LEN] = b"default hom3li";

static mut LBA: u64 = 0;
static mut OFF: usize = 0;

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}
fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

/// Boot arguments: hom3os.bootsel=<sector>:<byte> (decimal, leading zeros allowed).
pub fn init(args: &[u8]) {
    let key: &[u8] = b"hom3os.bootsel=";
    let mut i = 0;
    while i + key.len() <= args.len() {
        if &args[i..i + key.len()] == key {
            let mut j = i + key.len();
            let mut lba: u64 = 0;
            let mut nd = 0;
            while j < args.len() && args[j].is_ascii_digit() && nd < 12 {
                lba = lba * 10 + (args[j] - b'0') as u64;
                j += 1;
                nd += 1;
            }
            if nd == 0 || j >= args.len() || args[j] != b':' {
                return;
            }
            j += 1;
            let mut off: usize = 0;
            let mut no = 0;
            while j < args.len() && args[j].is_ascii_digit() && no < 4 {
                off = off * 10 + (args[j] - b'0') as usize;
                j += 1;
                no += 1;
            }
            if no == 0 || lba == 0 || off + LEN > 512 {
                return;
            }
            wv(core::ptr::addr_of_mut!(LBA), lba);
            wv(core::ptr::addr_of_mut!(OFF), off);
            return;
        }
        i += 1;
    }
}

fn byte(buf: &[u32; 128], i: usize) -> u8 {
    (buf[i / 4] >> (8 * (i % 4))) as u8
}

fn set_byte(buf: &mut [u32; 128], i: usize, v: u8) {
    let sh = 8 * (i % 4);
    buf[i / 4] = (buf[i / 4] & !(0xFFu32 << sh)) | ((v as u32) << sh);
}

fn matches(buf: &[u32; 128], off: usize, want: &[u8; LEN]) -> bool {
    (0..LEN).all(|k| byte(buf, off + k) == want[k])
}

fn place() -> Result<(u64, usize), &'static str> {
    let lba = rv(core::ptr::addr_of!(LBA));
    if lba == 0 {
        return Err("this card's boot menu names no place of its default line (hom3os.bootsel)");
    }
    Ok((lba, rv(core::ptr::addr_of!(OFF))))
}

/// The system the next start boots: true = HOM3 Linux, false = HOM3OS.
pub fn next_is_linux(c: &sd::Card) -> Result<bool, &'static str> {
    let (lba, off) = place()?;
    let mut buf = [0u32; 128];
    sd::read_block(c, lba, &mut buf).map_err(|_| "card read failed")?;
    if matches(&buf, off, LINUX) {
        Ok(true)
    } else if matches(&buf, off, HOM3OS) {
        Ok(false)
    } else {
        Err("the boot menu on the card has changed; not touching it")
    }
}

/// Every start from now on boots HOM3 Linux (true) or HOM3OS (false).
pub fn set_next(c: &sd::Card, linux: bool) -> Result<(), &'static str> {
    let (lba, off) = place()?;
    let mut buf = [0u32; 128];
    sd::read_block(c, lba, &mut buf).map_err(|_| "card read failed")?;
    if !matches(&buf, off, LINUX) && !matches(&buf, off, HOM3OS) {
        return Err("the boot menu on the card has changed; not touching it");
    }
    let want = if linux { LINUX } else { HOM3OS };
    for k in 0..LEN {
        set_byte(&mut buf, off + k, want[k]);
    }
    sd::write_block(c, lba, &buf).map_err(|_| "card write failed")?;
    let mut back = [0u32; 128];
    sd::read_block(c, lba, &mut back).map_err(|_| "card read-back failed")?;
    if back != buf {
        return Err("card read-back differs");
    }
    Ok(())
}
