//! RAM overlay filesystem: everything a program writes lands here (config,
//! logs, databases, temp files), on top of the read-only image. Files are
//! whole in RAM (bump arena, grown by copying); paths are full, normalized,
//! without the leading '/'. Unlinking an image file leaves a whiteout so it
//! reads as gone. The overlay lives at RAMFS_BASE..RAMFS_END (not in .bss).

pub const RAMFS_BASE: usize = 0x8400_0000;
pub const RAMFS_END: usize = 0x9400_0000;

pub const MAX_NODES: usize = 2048;
pub const PATH_MAX: usize = 255;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Free,
    File,
    Dir,
    Whiteout,
}

#[derive(Clone, Copy)]
pub struct Node {
    pub kind: Kind,
    pub path: [u8; PATH_MAX + 1],
    pub plen: usize,
    pub data: usize, // arena address (files)
    pub cap: usize,
    pub size: usize,
    pub mode: u32,
}

const EMPTY: Node = Node { kind: Kind::Free, path: [0; PATH_MAX + 1], plen: 0, data: 0, cap: 0, size: 0, mode: 0o644 };

static mut NODES: [Node; MAX_NODES] = [EMPTY; MAX_NODES];
static mut NEXT: usize = RAMFS_BASE;
static mut USED_NODES: usize = 0;

// Chunks are power-of-two sizes from 4 KiB (class 0) to 128 MiB (class 15);
// freed chunks go on a per-class free list (next pointer in the chunk's
// first word) and are handed out again before the arena grows. Files that
// SQLite opens and deletes all day long, growing WAL files and the serial
// uploads therefore reuse memory instead of exhausting it.
const CLASSES: usize = 16;
static mut FREE: [usize; CLASSES] = [0; CLASSES];
static mut FREE_BYTES: usize = 0;

fn nodes() -> &'static mut [Node; MAX_NODES] {
    unsafe { &mut *core::ptr::addr_of_mut!(NODES) }
}

fn class_of(n: usize) -> usize {
    let mut c = 0usize;
    let mut size = 4096usize;
    while size < n && c + 1 < CLASSES {
        size <<= 1;
        c += 1;
    }
    c
}

fn class_size(c: usize) -> usize {
    4096usize << c
}

fn rv_usize(p: *const usize) -> usize {
    unsafe { core::ptr::read_volatile(p) }
}
fn wv_usize(p: *mut usize, v: usize) {
    unsafe { core::ptr::write_volatile(p, v) }
}

/// A zeroed chunk of at least `n` bytes; the returned capacity is its class size.
fn arena_alloc(n: usize) -> Option<(usize, usize)> {
    let c = class_of(n);
    let size = class_size(c);
    if size < n {
        return None; // larger than the biggest class
    }
    let head = rv_usize(unsafe { core::ptr::addr_of!(FREE[c]) });
    let p = if head != 0 {
        let next = rv_usize(head as *const usize);
        wv_usize(unsafe { core::ptr::addr_of_mut!(FREE[c]) }, next);
        let fb = core::ptr::addr_of_mut!(FREE_BYTES);
        wv_usize(fb, rv_usize(fb).saturating_sub(size));
        head
    } else {
        let cur = rv_usize(core::ptr::addr_of!(NEXT));
        if cur + size > RAMFS_END {
            return None;
        }
        wv_usize(core::ptr::addr_of_mut!(NEXT), cur + size);
        cur
    };
    // RAM is not zero after the boot loader, and a reused chunk holds old data
    unsafe { core::ptr::write_bytes(p as *mut u8, 0, size) };
    Some((p, size))
}

fn arena_free(p: usize, cap: usize) {
    if p == 0 || cap == 0 {
        return;
    }
    let c = class_of(cap);
    let head = unsafe { core::ptr::addr_of_mut!(FREE[c]) };
    wv_usize(p as *mut usize, rv_usize(head));
    wv_usize(head, p);
    let fb = core::ptr::addr_of_mut!(FREE_BYTES);
    wv_usize(fb, rv_usize(fb) + cap);
}

/// Bytes the arena has grown to, minus what sits on the free lists.
static mut GEN: u64 = 0;
static mut LAST_CHANGE_MS: u64 = 0;

/// Count a change to the overlay .
fn bump() {
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(GEN), core::ptr::read_volatile(core::ptr::addr_of!(GEN)) + 1);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(LAST_CHANGE_MS), crate::time::uptime_ms_raw());
    }
}

/// Changes so far (creates, writes, truncates, renames, removals, modes).
pub fn generation() -> u64 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(GEN)) }
}

/// Uptime (ms) of the last change.
pub fn last_change_ms() -> u64 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(LAST_CHANGE_MS)) }
}

pub fn bytes_used() -> usize {
    let next = rv_usize(core::ptr::addr_of!(NEXT));
    let free = rv_usize(core::ptr::addr_of!(FREE_BYTES));
    (next - RAMFS_BASE).saturating_sub(free)
}

pub fn arena_bytes() -> usize {
    RAMFS_END - RAMFS_BASE
}

pub fn node_count() -> usize {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(USED_NODES)) }
}

/// Normalize a path into `out`: no leading/trailing '/', `.` and `..`
/// resolved. Returns the length. "/" and "" become "" (the root).
pub fn normalize(path: &str, out: &mut [u8; PATH_MAX + 1]) -> usize {
    let mut len = 0usize;
    for comp in path.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            // drop the last component
            while len > 0 && out[len - 1] != b'/' {
                len -= 1;
            }
            if len > 0 {
                len -= 1; // the '/'
            }
            continue;
        }
        let need = comp.len() + if len > 0 { 1 } else { 0 };
        if len + need > PATH_MAX {
            break;
        }
        if len > 0 {
            out[len] = b'/';
            len += 1;
        }
        out[len..len + comp.len()].copy_from_slice(comp.as_bytes());
        len += comp.len();
    }
    len
}

pub fn path_of(id: usize) -> &'static str {
    let n = &nodes()[id];
    core::str::from_utf8(&n.path[..n.plen]).unwrap_or("")
}

pub fn name_of(id: usize) -> &'static str {
    let p = path_of(id);
    match p.rfind('/') {
        Some(k) => &p[k + 1..],
        None => p,
    }
}

pub fn node(id: usize) -> Option<Node> {
    let n = nodes();
    if id < MAX_NODES && n[id].kind != Kind::Free {
        Some(n[id])
    } else {
        None
    }
}

/// Find a node by normalized path (bytes, no leading '/').
pub fn find(np: &[u8]) -> Option<usize> {
    let n = nodes();
    for i in 0..MAX_NODES {
        if n[i].kind != Kind::Free && n[i].plen == np.len() && &n[i].path[..n[i].plen] == np {
            return Some(i);
        }
    }
    None
}

fn alloc_node(np: &[u8], kind: Kind) -> Option<usize> {
    if np.is_empty() || np.len() > PATH_MAX {
        return None;
    }
    let n = nodes();
    for i in 0..MAX_NODES {
        if n[i].kind == Kind::Free {
            n[i] = EMPTY;
            n[i].kind = kind;
            n[i].path[..np.len()].copy_from_slice(np);
            n[i].plen = np.len();
            unsafe {
                let p = core::ptr::addr_of_mut!(USED_NODES);
                core::ptr::write_volatile(p, core::ptr::read_volatile(p) + 1);
            }
            return Some(i);
        }
    }
    None
}

fn free_node(id: usize) {
    let n = nodes();
    if n[id].kind != Kind::Free {
        arena_free(n[id].data, n[id].cap);
        n[id].data = 0;
        n[id].cap = 0;
        n[id].size = 0;
        n[id].kind = Kind::Free;
        unsafe {
            let p = core::ptr::addr_of_mut!(USED_NODES);
            core::ptr::write_volatile(p, core::ptr::read_volatile(p).saturating_sub(1));
        }
    }
}

/// Create (or truncate, when it exists) a file. A whiteout at that path is
/// replaced by the file.
pub fn create_file(np: &[u8]) -> Option<usize> {
    bump();
    if let Some(id) = find(np) {
        let n = nodes();
        match n[id].kind {
            Kind::File => {
                n[id].size = 0;
                return Some(id);
            }
            Kind::Whiteout => {
                n[id].kind = Kind::File;
                n[id].size = 0;
                n[id].cap = 0;
                n[id].data = 0;
                return Some(id);
            }
            _ => return None,
        }
    }
    alloc_node(np, Kind::File)
}

pub fn mkdir(np: &[u8]) -> Option<usize> {
    bump();
    if let Some(id) = find(np) {
        let n = nodes();
        if n[id].kind == Kind::Whiteout {
            n[id].kind = Kind::Dir;
            return Some(id);
        }
        return None;
    }
    alloc_node(np, Kind::Dir)
}

pub fn whiteout(np: &[u8]) -> bool {
    bump();
    if let Some(id) = find(np) {
        let n = nodes();
        arena_free(n[id].data, n[id].cap);
        n[id].data = 0;
        n[id].cap = 0;
        n[id].size = 0;
        n[id].kind = Kind::Whiteout;
        return true;
    }
    alloc_node(np, Kind::Whiteout).is_some()
}

/// Remove a node (file or empty dir); `shadow` = the image also has this
/// path, so leave a whiteout instead of freeing the slot.
pub fn remove(id: usize, shadow: bool) {
    bump();
    if shadow {
        let n = nodes();
        arena_free(n[id].data, n[id].cap);
        n[id].data = 0;
        n[id].cap = 0;
        n[id].size = 0;
        n[id].kind = Kind::Whiteout;
    } else {
        free_node(id);
    }
}

pub fn rename(id: usize, np: &[u8]) -> bool {
    bump();
    if np.is_empty() || np.len() > PATH_MAX {
        return false;
    }
    if let Some(other) = find(np) {
        if other != id {
            free_node(other);
        }
    }
    let n = nodes();
    n[id].path[..np.len()].copy_from_slice(np);
    n[id].plen = np.len();
    true
}

/// A chunk of the arena for a file that is filled before it has a name:
/// (address, capacity), zeroed. No node points at it, so nothing else can
/// reach, move or free it until `publish` gives it its name; `chunk_free`
/// hands back one that never got that far.
pub fn chunk(size: usize) -> Option<(usize, usize)> {
    arena_alloc(size.max(1))
}

pub fn chunk_free(data: usize, cap: usize) {
    arena_free(data, cap);
}

/// The file at `np` becomes the `size` bytes in a chunk that `chunk` gave, in
/// one step: a reader finds the old file or the whole new one. The node keeps
/// its place; the old bytes are freed, a whiteout there becomes the file.
/// None, with the chunk still the caller's, when `np` is a directory or no
/// node is free.
pub fn publish(np: &[u8], data: usize, cap: usize, size: usize) -> Option<usize> {
    if data == 0 || size > cap {
        return None;
    }
    let id = match find(np) {
        Some(id) => match nodes()[id].kind {
            Kind::File | Kind::Whiteout => id,
            _ => return None,
        },
        None => alloc_node(np, Kind::File)?,
    };
    bump();
    let n = nodes();
    arena_free(n[id].data, n[id].cap);
    n[id].kind = Kind::File;
    n[id].data = data;
    n[id].cap = cap;
    n[id].size = size;
    Some(id)
}

fn ensure_cap(id: usize, want: usize) -> bool {
    let n = nodes();
    if want <= n[id].cap {
        return true;
    }
    let (dst, cap) = match arena_alloc(want) {
        Some(a) => a,
        None => return false,
    };
    if n[id].size > 0 {
        unsafe { core::ptr::copy_nonoverlapping(n[id].data as *const u8, dst as *mut u8, n[id].size) };
    }
    arena_free(n[id].data, n[id].cap);
    n[id].data = dst;
    n[id].cap = cap;
    true
}

/// Reserve capacity for a known final size (restore, recv): one chunk
/// instead of a chain of doublings.
pub fn reserve(id: usize, size: usize) -> bool {
    ensure_cap(id, size)
}

/// Write at `pos` (extends; the gap is zero-filled). Returns bytes written.
pub fn write(id: usize, pos: usize, data: &[u8]) -> Option<usize> {
    bump();
    let end = pos.checked_add(data.len())?;
    if !ensure_cap(id, end) {
        return None;
    }
    let n = nodes();
    if pos > n[id].size {
        unsafe { core::ptr::write_bytes((n[id].data + n[id].size) as *mut u8, 0, pos - n[id].size) };
    }
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), (n[id].data + pos) as *mut u8, data.len()) };
    if end > n[id].size {
        n[id].size = end;
    }
    Some(data.len())
}

pub fn read(id: usize, pos: usize, buf: &mut [u8]) -> usize {
    let n = nodes();
    if pos >= n[id].size {
        return 0;
    }
    let k = (n[id].size - pos).min(buf.len());
    unsafe { core::ptr::copy_nonoverlapping((n[id].data + pos) as *const u8, buf.as_mut_ptr(), k) };
    k
}

pub fn truncate(id: usize, len: usize) -> bool {
    bump();
    if !ensure_cap(id, len) {
        return false;
    }
    let n = nodes();
    if len > n[id].size {
        unsafe { core::ptr::write_bytes((n[id].data + n[id].size) as *mut u8, 0, len - n[id].size) };
    }
    n[id].size = len;
    true
}

pub fn size(id: usize) -> usize {
    nodes()[id].size
}

/// A shared, writable view of a file for mmap(MAP_SHARED): the file's own
/// bytes in the arena, so every mapping of it and every read/write of it
/// see the same memory (SQLite's WAL index needs exactly this). Capacity is
/// reserved generously so later growth does not move the data.
pub fn map_shared(id: usize, off: usize, len: usize) -> Option<usize> {
    let want = (off + len).max(1024 * 1024);
    if !ensure_cap(id, want) {
        return None;
    }
    let n = nodes()[id];
    Some(n.data + off)
}

pub fn set_mode(id: usize, mode: u32) {
    bump();
    nodes()[id].mode = mode;
}

/// The whole file as a slice (files are contiguous in the arena).
pub fn data_slice(id: usize) -> &'static [u8] {
    let n = nodes()[id];
    if n.size == 0 {
        return &[];
    }
    unsafe { core::slice::from_raw_parts(n.data as *const u8, n.size) }
}

/// Next node after index `after` that is a direct child of directory `dnp`
/// (normalized, "" = root). Whiteouts are skipped.
pub fn next_child(dnp: &[u8], after: usize) -> Option<usize> {
    let n = nodes();
    let mut i = after;
    while i < MAX_NODES {
        let nd = &n[i];
        if nd.kind == Kind::File || nd.kind == Kind::Dir {
            let p = &nd.path[..nd.plen];
            let rest: Option<&[u8]> = if dnp.is_empty() {
                Some(p)
            } else if p.len() > dnp.len() + 1 && p.starts_with(dnp) && p[dnp.len()] == b'/' {
                Some(&p[dnp.len() + 1..])
            } else {
                None
            };
            if let Some(r) = rest {
                if !r.contains(&b'/') {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

/// Any live node directly or indirectly under `dnp`? (rmdir check)
pub fn has_children(dnp: &[u8]) -> bool {
    next_child(dnp, 0).is_some()
}
