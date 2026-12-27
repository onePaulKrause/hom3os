//! The RAM overlay on the card and over the serial line, so a new
//! package or an edited app file does not need a reflash:
//!   `recv <path> <bytes>`  the terminal takes base64 text that follows (a
//!                          paste from tools/send.ps1) into the overlay
//!   `fs save` / `fs load` / `fs drop`  snapshot the overlay to the HOM3OS
//!                          region of the card (after the vault record),
//!                          restore it (also at boot), or erase the snapshot.
//! Snapshot layout at OVERLAY_LBA: a header sector ("H3OV0001", node count,
//! data sectors), then per node one 512-byte record (kind, path, size)
//! followed by its data, 512-aligned.

use crate::ramfs;
use crate::sd::{self, Card};

const MAGIC: &[u8; 8] = b"H3OV0001";
/// sectors after the vault record where the snapshot starts
pub const OFFSET_SECTORS: u64 = 2048;

fn w32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn w64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn r32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn r64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7]])
}

fn sector_bytes(s: &mut [u32; 128]) -> &mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(s.as_mut_ptr() as *mut u8, 512) }
}

// ------------------------------------------------------------- snapshots
// Two slots, used in turn: slot A where the single snapshot
// always lived, slot B right after it. A save writes the slot that does NOT
// hold the newest snapshot: its header is erased first and written last,
// with a sequence number one higher, so a power cut mid-save leaves the other
// slot whole. The overlay is first copied into staging RAM with interrupts
// masked; system calls also run masked, so the copy is one point in time
// (as if power were cut at that instant, which SQLite's journal recovers).
// The copy then goes to the card while everything else keeps running.

/// Sectors per slot: header + 256 MiB of records and data (+1 MiB spare).
pub const SLOT_SECTORS: u64 = 526_336;
const MAGIC2: &[u8; 8] = b"H3OV0002";
/// Staging RAM for the point-in-time copy (proc.rs memory map).
/// (A virtual machine's lies 2 MiB lower: it ends below 3 GiB there, which is
/// all the memory some computers can give one.)
pub const STAGE_BASE: usize = if crate::board::VM { 0xAFE0_0000 } else { 0xB000_0000 };
const STAGE_BYTES: usize = 257 * 1024 * 1024;
const _: () = assert!(!crate::board::VM || crate::virt::NEEDS >= (STAGE_BASE + STAGE_BYTES) as u64);
/// Background saving: after QUIET_MS without changes, or at most MAX_WAIT_MS
/// after the first unsaved change while changes keep coming.
pub const QUIET_MS: u64 = 5_000;
pub const MAX_WAIT_MS: u64 = 300_000;

fn slot_base(vault_lba: u64, slot: usize) -> u64 {
    vault_lba + OFFSET_SECTORS + slot as u64 * SLOT_SECTORS
}

#[derive(Clone, Copy)]
struct Hdr {
    nodes: usize,
    bytes: usize,
    seq: u64,
}

fn header(c: &Card, base: u64) -> Option<Hdr> {
    let mut sec = [0u32; 128];
    sd::read_block(c, base, &mut sec).ok()?;
    let b = sector_bytes(&mut sec);
    let seq = if &b[..8] == MAGIC2 {
        r64(b, 32)
    } else if &b[..8] == MAGIC {
        0 // a snapshot from before this round
    } else {
        return None;
    };
    Some(Hdr { nodes: r32(b, 8) as usize, bytes: r64(b, 24) as usize, seq })
}

/// The slot holding the newest snapshot.
fn newest(c: &Card, vault_lba: u64) -> Option<(usize, Hdr)> {
    match (header(c, slot_base(vault_lba, 0)), header(c, slot_base(vault_lba, 1))) {
        (Some(a), Some(b)) => Some(if b.seq > a.seq { (1, b) } else { (0, a) }),
        (Some(a), None) => Some((0, a)),
        (None, Some(b)) => Some((1, b)),
        (None, None) => None,
    }
}

/// Copy the overlay into staging RAM as snapshot sectors (a record per node,
/// then its data, 512-aligned). Returns (nodes, bytes, sectors, generation).
fn stage() -> Result<(usize, usize, u64, u64), &'static str> {
    crate::gic::critical(|| {
        let dst = STAGE_BASE as *mut u8;
        let mut off = 0usize;
        let mut nodes = 0usize;
        let mut bytes = 0usize;
        for id in 0..ramfs::MAX_NODES {
            let n = match ramfs::node(id) {
                Some(n) => n,
                None => continue,
            };
            if n.kind != ramfs::Kind::File && n.kind != ramfs::Kind::Dir && n.kind != ramfs::Kind::Whiteout {
                continue;
            }
            let size = if n.kind == ramfs::Kind::File { n.size } else { 0 };
            let padded = (size + 511) & !511;
            if off + 512 + padded > STAGE_BYTES {
                return Err("overlay too large for the snapshot area (256 MB)");
            }
            unsafe {
                core::ptr::write_bytes(dst.add(off), 0, 512);
                let r = core::slice::from_raw_parts_mut(dst.add(off), 512);
                r[0] = match n.kind {
                    ramfs::Kind::File => 1,
                    ramfs::Kind::Dir => 2,
                    _ => 3,
                };
                r[1] = n.plen as u8;
                r[2] = (n.plen >> 8) as u8;
                r[4..4 + n.plen].copy_from_slice(&n.path[..n.plen]);
                w64(r, 264, size as u64);
                w32(r, 272, n.mode);
                off += 512;
                if size > 0 {
                    let data = ramfs::data_slice(id);
                    let k = size.min(data.len());
                    core::ptr::copy_nonoverlapping(data.as_ptr(), dst.add(off), k);
                    core::ptr::write_bytes(dst.add(off + k), 0, padded - k);
                    off += padded;
                }
            }
            nodes += 1;
            bytes += size;
        }
        Ok((nodes, bytes, (off / 512) as u64, ramfs::generation()))
    })
}

/// Sectors per multi-sector write (128 KiB), and a read-back buffer for
/// verifying each one against the staging copy.
const CHUNK: usize = 256;
static mut READBACK: [u32; CHUNK * 128] = [0; CHUNK * 128];
static mut FAST_CHUNKS: u64 = 0;
static mut SLOW_CHUNKS: u64 = 0;

/// (chunks written multi-sector and verified, chunks that fell back to
/// single-sector writes) this boot.
pub fn write_stats() -> (u64, u64) {
    (rv(core::ptr::addr_of!(FAST_CHUNKS)), rv(core::ptr::addr_of!(SLOW_CHUNKS)))
}

/// One chunk from staging to the card: multi-sector write, read back and
/// compare; on any difference, single-sector writes (the proven path).
fn write_chunk(c: &Card, lba: u64, first: usize, n: usize) -> Result<(), &'static str> {
    let src = unsafe { core::slice::from_raw_parts((STAGE_BASE + first * 512) as *const u32, n * 128) };
    let rb = unsafe { &mut *core::ptr::addr_of_mut!(READBACK) };
    let fast = sd::write_blocks(c, lba, n, src).is_ok()
        && sd::read_blocks(c, lba, n, &mut rb[..n * 128]).is_ok()
        && rb[..n * 128] == src[..];
    if fast {
        wv(core::ptr::addr_of_mut!(FAST_CHUNKS), rv(core::ptr::addr_of!(FAST_CHUNKS)) + 1);
        return Ok(());
    }
    wv(core::ptr::addr_of_mut!(SLOW_CHUNKS), rv(core::ptr::addr_of!(SLOW_CHUNKS)) + 1);
    let mut sec = [0u32; 128];
    for i in 0..n {
        sec.copy_from_slice(&src[i * 128..(i + 1) * 128]);
        sd::write_block(c, lba + i as u64, &sec).map_err(|_| "card write failed (data)")?;
    }
    if sd::read_blocks(c, lba, n, &mut rb[..n * 128]).is_err() || rb[..n * 128] != src[..] {
        return Err("card data read back differently from what was written");
    }
    Ok(())
}

/// Write staged sectors to a slot: erase its header, data, header last.
fn write_slot(c: &Card, base: u64, data_sectors: u64, nodes: usize, bytes: usize, seq: u64) -> Result<(), &'static str> {
    let zero = [0u32; 128];
    sd::write_block(c, base, &zero).map_err(|_| "card write failed (header)")?;
    let mut sec = [0u32; 128];
    let mut i = 0usize;
    let total = data_sectors as usize;
    while i < total {
        let n = (total - i).min(CHUNK);
        write_chunk(c, base + 1 + i as u64, i, n)?;
        i += n;
    }
    if dropped() {
        // `fs drop` ran while this save was writing: leave the slot invalid
        return Err("the snapshot was dropped during the save");
    }
    {
        let b = sector_bytes(&mut sec);
        for x in b.iter_mut() {
            *x = 0;
        }
        b[..8].copy_from_slice(MAGIC2);
        w32(b, 8, nodes as u32);
        w64(b, 16, data_sectors + 1);
        w64(b, 24, bytes as u64);
        w64(b, 32, seq);
    }
    sd::write_block(c, base, &sec).map_err(|_| "card write failed (header)")
}

static mut SAVING: bool = false;
/// `fs drop` this boot: nothing is saved again until the next boot, so the
/// next boot starts with an empty overlay (the image as built).
static mut DROPPED: bool = false;
static mut SAVED_GEN: u64 = 0;
static mut SAVES: u32 = 0;
static mut LAST_SAVE_MS: u64 = 0; // uptime when the last save finished
static mut LAST_SAVE_TOOK: u64 = 0; // ms
static mut LAST_ERR: &str = "";

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}
fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

/// Everything in the overlay is on the card (after a restore or a save).
pub fn mark_clean() {
    wv(core::ptr::addr_of_mut!(SAVED_GEN), ramfs::generation());
}

/// Changes since the last save.
pub fn unsaved() -> bool {
    !dropped() && ramfs::generation() != rv(core::ptr::addr_of!(SAVED_GEN))
}

/// `fs drop` ran this boot.
pub fn dropped() -> bool {
    rv(core::ptr::addr_of!(DROPPED))
}

/// (saves this boot, uptime ms of the last, how long it took ms, last error).
pub fn save_stats() -> (u32, u64, u64, &'static str) {
    (rv(core::ptr::addr_of!(SAVES)), rv(core::ptr::addr_of!(LAST_SAVE_MS)), rv(core::ptr::addr_of!(LAST_SAVE_TOOK)), rv(core::ptr::addr_of!(LAST_ERR)))
}

/// Save the overlay now: a consistent copy, written to the slot that does not
/// hold the newest snapshot. Returns (nodes, bytes).
pub fn save(c: &Card, vault_lba: u64) -> Result<(usize, usize), &'static str> {
    let mine = crate::gic::critical(|| {
        if rv(core::ptr::addr_of!(SAVING)) {
            false
        } else {
            wv(core::ptr::addr_of_mut!(SAVING), true);
            true
        }
    });
    if !mine {
        return Err("a save is already running");
    }
    let r = save_body(c, vault_lba);
    wv(core::ptr::addr_of_mut!(SAVING), false);
    r
}

/// The save itself, with SAVING held by the caller (save, or a holder below).
fn save_body(c: &Card, vault_lba: u64) -> Result<(usize, usize), &'static str> {
    if dropped() {
        return Err("the snapshot was dropped: the next boot starts fresh, nothing is saved until then");
    }
    let t0 = crate::time::uptime_ms_raw();
    let r = (|| -> Result<(usize, usize), &'static str> {
        let (slot, seq) = match newest(c, vault_lba) {
            Some((s, h)) => (1 - s, h.seq + 1),
            None => (0, 1),
        };
        if slot_base(vault_lba, slot) + SLOT_SECTORS > c.blocks {
            return Err("the card is too small for the snapshot area");
        }
        let (nodes, bytes, sectors, gen) = stage()?;
        write_slot(c, slot_base(vault_lba, slot), sectors, nodes, bytes, seq)?;
        wv(core::ptr::addr_of_mut!(SAVED_GEN), gen);
        Ok((nodes, bytes))
    })();
    let t1 = crate::time::uptime_ms_raw();
    match r {
        Ok(_) => {
            wv(core::ptr::addr_of_mut!(SAVES), rv(core::ptr::addr_of!(SAVES)) + 1);
            wv(core::ptr::addr_of_mut!(LAST_SAVE_MS), t1);
            wv(core::ptr::addr_of_mut!(LAST_SAVE_TOOK), t1 - t0);
            wv(core::ptr::addr_of_mut!(LAST_ERR), "");
        }
        Err(e) => wv(core::ptr::addr_of_mut!(LAST_ERR), e),
    }
    r
}

// ------------------------------------------------------------- saves held
// update.rs (an update from the stick, a backup to it) holds saves off for
// its run: the staging RAM is then its own for its buffers, and the newest
// snapshot stays where it is while it is copied. A save already running is
// waited for first (as final_save does).

/// Saves held off; Err when one still runs after `wait_ms`.
pub fn hold(wait_ms: u64) -> Result<(), &'static str> {
    let t0 = crate::time::uptime_ms_raw();
    loop {
        let mine = crate::gic::critical(|| {
            if rv(core::ptr::addr_of!(SAVING)) {
                false
            } else {
                wv(core::ptr::addr_of_mut!(SAVING), true);
                true
            }
        });
        if mine {
            return Ok(());
        }
        if crate::time::uptime_ms_raw().saturating_sub(t0) >= wait_ms {
            return Err("a save of your files is still running after the wait");
        }
        crate::sched::sleep_ms(10);
    }
}

/// Saves go on again.
pub fn release() {
    wv(core::ptr::addr_of_mut!(SAVING), false);
}

/// With saves held: what is unsaved saved now (into the slot that does not
/// hold the newest snapshot, as every save); Ok(None) when nothing is.
pub fn save_held(c: &Card, vault_lba: u64, force: bool) -> Result<Option<(usize, usize)>, &'static str> {
    if !force && !unsaved() {
        return Ok(None);
    }
    save_body(c, vault_lba).map(Some)
}

/// With saves held: the newest snapshot as it lies on the card, (its first
/// sector, its sectors with the header, its files and folders, their
/// bytes); None when there is none or it is one from before this round's
/// header (a save then writes one).
pub fn newest_span(c: &Card, vault_lba: u64) -> Option<(u64, u64, usize, usize)> {
    let (slot, h) = newest(c, vault_lba)?;
    let base = slot_base(vault_lba, slot);
    let mut sec = [0u32; 128];
    sd::read_block(c, base, &mut sec).ok()?;
    let b = sector_bytes(&mut sec);
    if &b[..8] != MAGIC2 {
        return None;
    }
    let total = r64(b, 16);
    if total == 0 || total > SLOT_SECTORS {
        return None;
    }
    Some((base, total, h.nodes, h.bytes))
}

/// The staging RAM, for the one holding saves (update.rs).
pub fn staging() -> &'static mut [u32] {
    unsafe { core::slice::from_raw_parts_mut(STAGE_BASE as *mut u32, STAGE_BYTES / 4) }
}

/// Is there a snapshot? Some((nodes, bytes)) of the newest.
pub fn present(c: &Card, vault_lba: u64) -> Option<(usize, usize)> {
    newest(c, vault_lba).map(|(_, h)| (h.nodes, h.bytes))
}

/// The restore's own buffer: one card transfer (256 sectors), at a place of
/// its own in the map of proc.rs, outside .bss (the kernel's data must not
/// grow: the framebuffers follow it).
const LOAD_BUF: usize = 0xAE30_0000;
/// Sectors of a file's data read in one transfer during a restore.
pub const LOAD_RUN: usize = 256;

fn load_buf() -> &'static mut [u32] {
    unsafe { core::slice::from_raw_parts_mut(LOAD_BUF as *mut u32, LOAD_RUN * 128) }
}

/// How a file's data is read back: (sectors of this transfer, bytes of it
/// that are the file's), for `left` bytes still to come (pure).
pub const fn load_step(left: usize) -> (usize, usize) {
    let secs = (left + 511) / 512;
    let secs = if secs > LOAD_RUN { LOAD_RUN } else { secs };
    let bytes = if left < secs * 512 { left } else { secs * 512 };
    (secs, bytes)
}

/// Restore the newest snapshot into the overlay (existing overlay nodes stay;
/// same paths are replaced). Returns (nodes, bytes). A file's data comes off
/// the card a whole transfer at a time (it came a sector at a time until the
/// boot's stage numbers showed 4.2 s here for 19 MB: 38,000 single reads).
pub fn load(c: &Card, vault_lba: u64) -> Result<(usize, usize), &'static str> {
    let (slot, h) = newest(c, vault_lba).ok_or("no overlay snapshot on the card")?;
    let base = slot_base(vault_lba, slot);
    let count = h.nodes;
    let mut lba = base + 1;
    let mut sec = [0u32; 128];
    let mut bytes = 0usize;
    let mut done = 0usize;
    while done < count {
        sd::read_block(c, lba, &mut sec).map_err(|_| "card read failed (record)")?;
        lba += 1;
        let (kind, plen, size, mode, path) = {
            let b = sector_bytes(&mut sec);
            let plen = (b[1] as usize) | ((b[2] as usize) << 8);
            if plen == 0 || plen > ramfs::PATH_MAX {
                return Err("corrupt snapshot record");
            }
            let mut path = [0u8; ramfs::PATH_MAX + 1];
            path[..plen].copy_from_slice(&b[4..4 + plen]);
            (b[0], plen, r64(b, 264) as usize, r32(b, 272), path)
        };
        let np = &path[..plen];
        match kind {
            1 => {
                let id = ramfs::create_file(np).ok_or("overlay full (nodes)")?;
                ramfs::set_mode(id, mode);
                if !ramfs::reserve(id, size) {
                    return Err("overlay full (data)");
                }
                let mut pos = 0usize;
                while pos < size {
                    let (secs, k) = load_step(size - pos);
                    let buf = load_buf();
                    sd::read_blocks(c, lba, secs, &mut buf[..secs * 128]).map_err(|_| "card read failed (data)")?;
                    lba += secs as u64;
                    let b = unsafe { core::slice::from_raw_parts(buf.as_ptr() as *const u8, secs * 512) };
                    ramfs::write(id, pos, &b[..k]).ok_or("overlay full (data)")?;
                    pos += k;
                }
                bytes += size;
            }
            2 => {
                let _ = ramfs::mkdir(np);
            }
            _ => {
                let _ = ramfs::whiteout(np);
            }
        }
        done += 1;
    }
    mark_clean();
    Ok((done, bytes))
}

/// The last save before HOM3OS leaves (the handoff, power-off, a restart):
/// waits for a save already running (the autosave thread) to finish, up to
/// `wait_ms`, then saves what is still unsaved: a save cut off by the leaving
/// would lose the newest changes.
/// Ok(None): nothing was left to save (the running one covered it).
pub fn final_save(c: &Card, vault_lba: u64, wait_ms: u64) -> Result<Option<(usize, usize)>, &'static str> {
    let t0 = crate::time::uptime_ms_raw();
    while rv(core::ptr::addr_of!(SAVING)) && crate::time::uptime_ms_raw().saturating_sub(t0) < wait_ms {
        crate::sched::sleep_ms(10);
    }
    if rv(core::ptr::addr_of!(SAVING)) {
        return Err("a save is still running after the wait");
    }
    if !unsaved() {
        return Ok(None);
    }
    save(c, vault_lba).map(Some)
}

/// Erase both slot headers (the data stays until overwritten) and stop
/// saving until the next boot, which then starts from the image alone.
pub fn drop(c: &Card, vault_lba: u64) -> Result<(), &'static str> {
    wv(core::ptr::addr_of_mut!(DROPPED), true);
    let sec = [0u32; 128];
    sd::write_block(c, slot_base(vault_lba, 0), &sec).map_err(|_| "card write failed")?;
    sd::write_block(c, slot_base(vault_lba, 1), &sec).map_err(|_| "card write failed")
}

static mut AUTO_CARD: Option<Card> = None;
static mut AUTO_VAULT: u64 = 0;

/// Start background saving on its own kernel thread.
pub fn start_autosave(c: Card, vault_lba: u64) -> bool {
    unsafe {
        *core::ptr::addr_of_mut!(AUTO_CARD) = Some(c);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(AUTO_VAULT), vault_lba);
    }
    crate::sched::spawn("save", 1, autosave_entry).is_some()
}

extern "C" fn autosave_entry() {
    let mut dirty_since = 0u64;
    loop {
        crate::sched::sleep_ms(2_000);
        if !unsaved() {
            dirty_since = 0;
            continue;
        }
        let now = crate::time::uptime_ms_raw();
        if dirty_since == 0 {
            dirty_since = now;
        }
        let quiet = now.saturating_sub(ramfs::last_change_ms()) >= QUIET_MS;
        if quiet || now.saturating_sub(dirty_since) >= MAX_WAIT_MS {
            let c = unsafe { *core::ptr::addr_of!(AUTO_CARD) };
            if let Some(c) = c {
                let _ = save(&c, rv(core::ptr::addr_of!(AUTO_VAULT)));
            }
            dirty_since = 0;
        }
    }
}

// ------------------------------------------------------------- serial receive
fn b64_val(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// `recv <path> <bytes>`: decode base64 from the console into the overlay
/// file `path` until `want` bytes arrived (or 10 s of silence). Returns the
/// bytes stored and the SHA-256 of the file.
pub fn recv(path: &str, want: usize, next: &mut dyn FnMut() -> Option<u8>) -> Result<(usize, [u8; 32]), &'static str> {
    let mut np = [0u8; ramfs::PATH_MAX + 1];
    let n = ramfs::normalize(path, &mut np);
    if n == 0 {
        return Err("recv: give a file path");
    }
    let id = ramfs::create_file(&np[..n]).ok_or("recv: overlay full")?;
    ramfs::truncate(id, 0);
    if !ramfs::reserve(id, want) {
        return Err("recv: overlay full");
    }
    let mut chunk = [0u8; 4096];
    let mut cl = 0usize;
    let mut acc: u32 = 0;
    let mut nbits = 0u32;
    let mut got = 0usize;
    let mut last = crate::time::uptime_ms_raw();
    let mut dots = 0usize;
    while got < want {
        let c = match next() {
            Some(c) => c,
            None => {
                if crate::time::uptime_ms_raw().saturating_sub(last) > 10_000 {
                    break;
                }
                continue;
            }
        };
        last = crate::time::uptime_ms_raw();
        let v = match b64_val(c) {
            Some(v) => v,
            None => continue, // whitespace, '=', line ends
        };
        acc = (acc << 6) | v as u32;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            chunk[cl] = ((acc >> nbits) & 0xFF) as u8;
            cl += 1;
            got += 1;
            if cl == chunk.len() || got == want {
                ramfs::write(id, got - cl, &chunk[..cl]).ok_or("recv: overlay full")?;
                cl = 0;
                if got / (64 * 1024) > dots {
                    dots = got / (64 * 1024);
                    crate::putb(b'.');
                }
            }
        }
    }
    if cl > 0 {
        ramfs::write(id, got - cl, &chunk[..cl]).ok_or("recv: overlay full")?;
    }
    let data = ramfs::data_slice(id);
    let h = crate::sha256::digest(data);
    if got < want {
        return Err("recv: stopped early (timeout); the file is incomplete");
    }
    Ok((got, h))
}
