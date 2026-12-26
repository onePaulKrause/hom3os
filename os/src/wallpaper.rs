//! The background image: /etc/hom3os/wallpaper.jpg, drawn by the app's native
//! front end behind its screens (docs/OS-ABI.md). The image may carry
//! one from its build. SYS > Background puts a JPEG picture of the user's own,
//! from a USB stick, over it in the overlay (saved to the card with the rest of
//! their changes; the image's own stays untouched underneath), and takes it
//! away again.
//!
//! HOM3OS neither draws nor decodes the picture: it checks the JPEG signature
//! and the size, as the build does, and copies. SYS is HOM3OS's own screen, so
//! a picture the app cannot show can always be taken away again from here.
//!
//! The overlay is shared with the app's threads, so every look at it and every
//! change to it runs inside gic::critical (the kernel lock). The copy from the
//! stick takes a second or more and runs outside the lock, into a chunk of the
//! overlay that has no name yet: nothing else can reach it, and the file
//! appears whole in one step (ramfs::publish) or not at all.

use crate::{media, ramfs};

pub const PATH: &str = "/etc/hom3os/wallpaper.jpg";
/// What the user's picture was called on the stick, for SYS.
const PATH_NAME: &str = "/etc/hom3os/wallpaper.name";
/// The largest picture taken: the overlay is memory, written to the card whole at every save.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
pub const NAME_MAX: usize = 48;

pub const E_NO_APP: &str = "no app on this card to show a background: nothing changed";
pub const E_NOT_JPEG: &str = "not a JPEG picture: nothing changed";
pub const E_LARGE: &str = "larger than 8 MB: not taken (a smaller copy of it will do)";
pub const E_STICK: &str = "could not read all of it from the stick: nothing changed";
pub const E_ROOM: &str = "no room for it in the memory that keeps your changes: nothing changed";

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// no picture: the app's own colours
    None,
    /// the one the image was built with
    Built,
    /// the user's own, from a USB stick
    Yours,
}

#[derive(Clone, Copy)]
pub struct State {
    pub kind: Kind,
    pub bytes: u64,
    /// what the user's file was called on the stick (printable ASCII)
    pub name: [u8; NAME_MAX],
    pub name_len: usize,
    /// the image has one of its own: what taking the user's away brings back
    pub built: bool,
}

fn norm(p: &str) -> ([u8; ramfs::PATH_MAX + 1], usize) {
    let mut np = [0u8; ramfs::PATH_MAX + 1];
    let n = ramfs::normalize(p, &mut np);
    (np, n)
}

fn overlay_node(p: &str) -> Option<(usize, ramfs::Node)> {
    let (np, n) = norm(p);
    let id = ramfs::find(&np[..n])?;
    Some((id, ramfs::node(id)?))
}

/// The start of a JPEG file: the start-of-image marker and the next marker's first byte.
pub fn is_jpeg(first: &[u8]) -> bool {
    first.len() >= 3 && first[0] == 0xFF && first[1] == 0xD8 && first[2] == 0xFF
}

/// What the background is now, as a program opening the path finds it: the
/// overlay's file first (the user's), else the image's own.
pub fn state() -> State {
    crate::gic::critical(|| {
        let built = match crate::h3fs::resolve(PATH, false) {
            Some(e) if e.kind == crate::h3fs::Kind::File => Some(e.size),
            _ => None,
        };
        let mut st = State { kind: Kind::None, bytes: 0, name: [0; NAME_MAX], name_len: 0, built: built.is_some() };
        match overlay_node(PATH) {
            // a file there is the user's; a whiteout there (the picture deleted) or an empty file means none
            Some((_, node)) => {
                if node.kind == ramfs::Kind::File && node.size > 0 {
                    st.kind = Kind::Yours;
                    st.bytes = node.size as u64;
                    if let Some((nid, nn)) = overlay_node(PATH_NAME) {
                        if nn.kind == ramfs::Kind::File {
                            st.name_len = ramfs::read(nid, 0, &mut st.name);
                            // the overlay is the app's to write too: only what the panel's font draws
                            for b in st.name[..st.name_len].iter_mut() {
                                if !(0x20..0x7F).contains(b) {
                                    *b = b'?';
                                }
                            }
                        }
                    }
                }
            }
            None => {
                if let Some(size) = built {
                    st.kind = Kind::Built;
                    st.bytes = size;
                }
            }
        }
        st
    })
}

/// The JPEG picture `file` on a USB stick becomes the background; `name` is
/// what SYS calls it. Nothing changes until the whole of it is in memory and
/// is a JPEG; then it takes the place of the user's last one in one step. The
/// image's own, underneath, is never touched. Ok: its size.
pub fn set(file: &media::Node, name: &[u8]) -> Result<u64, &'static str> {
    if !crate::h3fs::mounted() {
        return Err(E_NO_APP);
    }
    if file.dir || file.size < 4 {
        return Err(E_NOT_JPEG);
    }
    if file.size > MAX_BYTES {
        return Err(E_LARGE);
    }
    let mut head = [0u8; 4];
    if media::read(file, 0, &mut head) != 4 {
        return Err(E_STICK);
    }
    if !is_jpeg(&head) {
        return Err(E_NOT_JPEG);
    }
    let size = file.size as usize;
    // room for all of it first, in a chunk of the overlay that has no name yet
    let (data, cap) = match crate::gic::critical(|| ramfs::chunk(size)) {
        Some(c) => c,
        None => return Err(E_ROOM),
    };
    // the copy: a second or more from a stick, so outside the kernel lock,
    // and the main loop's heartbeat is told it is away on purpose
    let buf = unsafe { core::slice::from_raw_parts_mut(data as *mut u8, size) };
    crate::MAIN_AWAY.store(true, core::sync::atomic::Ordering::Relaxed);
    let got = media::read_whole(file, buf);
    crate::MAIN_AWAY.store(false, core::sync::atomic::Ordering::Relaxed);
    let why = if got != size {
        Some(E_STICK)
    } else if !is_jpeg(buf) {
        Some(E_NOT_JPEG)
    } else {
        None
    };
    crate::gic::critical(|| {
        if let Some(e) = why {
            ramfs::chunk_free(data, cap);
            return Err(e);
        }
        let (np, n) = norm(PATH);
        if ramfs::publish(&np[..n], data, cap, size).is_none() {
            ramfs::chunk_free(data, cap);
            return Err(E_ROOM);
        }
        // what it was called on the stick, for SYS
        let (nm, k) = norm(PATH_NAME);
        if let Some(nid) = ramfs::create_file(&nm[..k]) {
            let _ = ramfs::write(nid, 0, &name[..name.len().min(NAME_MAX)]);
        }
        Ok(size as u64)
    })
}

/// The user's own picture taken away: the image's own shows again, or none
/// when it has none. True when there was one to take away. A whiteout at the
/// path (the picture deleted by the app) is not the user's picture and stays.
pub fn reset() -> bool {
    crate::gic::critical(|| {
        let mut was = false;
        for p in [PATH, PATH_NAME] {
            if let Some((id, node)) = overlay_node(p) {
                if node.kind == ramfs::Kind::File {
                    ramfs::remove(id, false);
                    was |= p == PATH;
                }
            }
        }
        was
    })
}
