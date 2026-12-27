//! Linux-compatible system calls (AArch64 numbers) for programs running on
//! HOM3OS: console, the filesystem image on the card (h3fs) with a
//! RAM overlay for everything written (ramfs), directories, symlinks, memory
//! (brk, anonymous and file-backed mmap), threads (clone + futex on the
//! scheduler), loopback sockets, pipes, epoll/poll, time, identity, exit.
//! Results in x0, errors as -errno, as Linux does, so musl, its dynamic
//! loader, CPython and its packages run unmodified.

use crate::exc::Frame;
use crate::h3fs::{self, Kind};
use crate::sd::Card;
use crate::{media, net, proc, ramfs, sched, time};

/// A card read at least this long (bytes) runs without the kernel lock.
const LONG_READ: usize = 256 * 1024;
const EPERM: i64 = 1;
const EIO: i64 = 5;
const ENODEV: i64 = 19;
const ESRCH: i64 = 3;
const EFAULT: i64 = 14;
const ENOENT: i64 = 2;
const EBADF: i64 = 9;
const ECHILD: i64 = 10;
const EAGAIN: i64 = 11;
const ENOMEM: i64 = 12;
const EACCES: i64 = 13;
const EEXIST: i64 = 17;
const ENOTDIR: i64 = 20;
const EISDIR: i64 = 21;
const EINVAL: i64 = 22;
const EMFILE: i64 = 24;
const ENOTTY: i64 = 25;
const ENOSPC: i64 = 28;
const ESPIPE: i64 = 29;
const EROFS: i64 = 30;
const ENOSYS: i64 = 38;
const ENOTEMPTY: i64 = 39;
const ENOTSOCK: i64 = 88;
const EPROTONOSUPPORT: i64 = 93;
const EAFNOSUPPORT: i64 = 97;
const ETIMEDOUT: i64 = 110;

const SYS_GETCWD: u64 = 17;
const SYS_EVENTFD2: u64 = 19;
const SYS_EPOLL_CREATE1: u64 = 20;
const SYS_EPOLL_CTL: u64 = 21;
const SYS_EPOLL_PWAIT: u64 = 22;
const SYS_DUP: u64 = 23;
const SYS_DUP3: u64 = 24;
const SYS_FCNTL: u64 = 25;
const SYS_IOCTL: u64 = 29;
const SYS_FLOCK: u64 = 32;
const SYS_MKDIRAT: u64 = 34;
const SYS_UNLINKAT: u64 = 35;
const SYS_SYMLINKAT: u64 = 36;
const SYS_LINKAT: u64 = 37;
const SYS_RENAMEAT: u64 = 38;
const SYS_TRUNCATE: u64 = 45;
const SYS_FTRUNCATE: u64 = 46;
const SYS_FALLOCATE: u64 = 47;
const SYS_FACCESSAT: u64 = 48;
const SYS_CHDIR: u64 = 49;
const SYS_FCHDIR: u64 = 50;
const SYS_FCHMOD: u64 = 52;
const SYS_FCHMODAT: u64 = 53;
const SYS_FCHOWNAT: u64 = 54;
const SYS_FCHOWN: u64 = 55;
const SYS_OPENAT: u64 = 56;
const SYS_CLOSE: u64 = 57;
const SYS_PIPE2: u64 = 59;
const SYS_GETDENTS64: u64 = 61;
const SYS_LSEEK: u64 = 62;
const SYS_READ: u64 = 63;
const SYS_WRITE: u64 = 64;
const SYS_READV: u64 = 65;
const SYS_WRITEV: u64 = 66;
const SYS_PREAD64: u64 = 67;
const SYS_PWRITE64: u64 = 68;
const SYS_SENDFILE: u64 = 71;
const SYS_PSELECT6: u64 = 72;
const SYS_PPOLL: u64 = 73;
const SYS_PRCTL: u64 = 167;
const SYS_READLINKAT: u64 = 78;
const SYS_NEWFSTATAT: u64 = 79;
const SYS_FSTAT: u64 = 80;
const SYS_SYNC: u64 = 81;
const SYS_FSYNC: u64 = 82;
const SYS_FDATASYNC: u64 = 83;
const SYS_UTIMENSAT: u64 = 88;
const SYS_EXIT: u64 = 93;
const SYS_EXIT_GROUP: u64 = 94;
const SYS_SET_TID_ADDRESS: u64 = 96;
const SYS_FUTEX: u64 = 98;
const SYS_SET_ROBUST_LIST: u64 = 99;
const SYS_GET_ROBUST_LIST: u64 = 100;
const SYS_NANOSLEEP: u64 = 101;
const SYS_CLOCK_GETTIME: u64 = 113;
const SYS_CLOCK_GETRES: u64 = 114;
const SYS_CLOCK_NANOSLEEP: u64 = 115;
const SYS_SCHED_SETAFFINITY: u64 = 122;
const SYS_SCHED_GETAFFINITY: u64 = 123;
const SYS_SCHED_YIELD: u64 = 124;
const SYS_KILL: u64 = 129;
const SYS_TKILL: u64 = 130;
const SYS_TGKILL: u64 = 131;
const SYS_SIGALTSTACK: u64 = 132;
const SYS_RT_SIGACTION: u64 = 134;
const SYS_RT_SIGPROCMASK: u64 = 135;
const SYS_RT_SIGTIMEDWAIT: u64 = 137;
const SYS_SETPGID: u64 = 154;
const SYS_GETPGID: u64 = 155;
const SYS_SETSID: u64 = 157;
const SYS_UNAME: u64 = 160;
const SYS_GETRLIMIT: u64 = 163;
const SYS_SETRLIMIT: u64 = 164;
const SYS_GETRUSAGE: u64 = 165;
const SYS_UMASK: u64 = 166;
const SYS_GETPID: u64 = 172;
const SYS_GETPPID: u64 = 173;
const SYS_GETUID: u64 = 174;
const SYS_GETEUID: u64 = 175;
const SYS_GETGID: u64 = 176;
const SYS_GETEGID: u64 = 177;
const SYS_GETTID: u64 = 178;
const SYS_SYSINFO: u64 = 179;
const SYS_SOCKET: u64 = 198;
const SYS_SOCKETPAIR: u64 = 199;
const SYS_BIND: u64 = 200;
const SYS_LISTEN: u64 = 201;
const SYS_ACCEPT: u64 = 202;
const SYS_CONNECT: u64 = 203;
const SYS_GETSOCKNAME: u64 = 204;
const SYS_GETPEERNAME: u64 = 205;
const SYS_SENDTO: u64 = 206;
const SYS_RECVFROM: u64 = 207;
const SYS_SETSOCKOPT: u64 = 208;
const SYS_GETSOCKOPT: u64 = 209;
const SYS_SHUTDOWN: u64 = 210;
const SYS_SENDMSG: u64 = 211;
const SYS_RECVMSG: u64 = 212;
const SYS_BRK: u64 = 214;
const SYS_MUNMAP: u64 = 215;
const SYS_MREMAP: u64 = 216;
const SYS_CLONE: u64 = 220;
const SYS_EXECVE: u64 = 221;
const SYS_MMAP: u64 = 222;
const SYS_MPROTECT: u64 = 226;
const SYS_FADVISE64: u64 = 223;
const SYS_MSYNC: u64 = 227;
const SYS_MADVISE: u64 = 233;
const SYS_MBIND: u64 = 235;
const SYS_ACCEPT4: u64 = 242;
const SYS_WAIT4: u64 = 260;
const SYS_PRLIMIT64: u64 = 261;
const SYS_RENAMEAT2: u64 = 276;
const SYS_GETRANDOM: u64 = 278;
const SYS_MEMBARRIER: u64 = 283;
const SYS_STATX: u64 = 291;
const SYS_RSEQ: u64 = 293;
const SYS_PIDFD_OPEN: u64 = 434;
const SYS_FACCESSAT2: u64 = 439;

const MAX_FD: usize = 256;
const PM: usize = ramfs::PATH_MAX;
const AT_FDCWD: i32 = -100;
const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
const AT_REMOVEDIR: u64 = 0x200;
const AT_EMPTY_PATH: u64 = 0x1000;
const O_CREAT: u64 = 0x40;
const O_EXCL: u64 = 0x80;
const O_TRUNC: u64 = 0x200;
const O_APPEND: u64 = 0x400;
const O_NONBLOCK: u64 = 0x800;
const O_DIRECTORY: u64 = 0x4000;
const PROT_NONE: u64 = 0;
const MAP_SHARED: u64 = 0x01;
const MAP_FIXED: u64 = 0x10;
const CLONE_VM: u64 = 0x100;
const CLONE_SETTLS: u64 = 0x80000;
const CLONE_PARENT_SETTID: u64 = 0x100000;
const CLONE_CHILD_CLEARTID: u64 = 0x200000;
const CLONE_CHILD_SETTID: u64 = 0x1000000;
const EPOLLIN: u32 = 1;
const EPOLLOUT: u32 = 4;
const EPOLLHUP: u32 = 0x10;
const EPOLLRDNORM: u32 = 0x40;
const MSG_PEEK: u64 = 2;
const MSG_DONTWAIT: u64 = 0x40;
const IMG_DONE: u64 = 1 << 40; // getdents cursor: image children listed, now ramfs

#[derive(Clone, Copy)]
enum FdKind {
    Console,
    Rom(&'static [u8]),
    File(h3fs::Entry),
    Dir(h3fs::Entry),
    Mem(usize),
    MemDir(usize),
    /// a file / a directory on removable media (media.rs); the directory
    /// with vol 0xFF is /media itself
    Media(media::Node),
    MediaDir(media::Node),
    Null,
    Zero,
    Random,
    Sock(usize),
    PipeR(usize),
    PipeW(usize),
    Event(usize),
    Epoll(usize),
    /// /dev/hom3/screen: the holder of the panel and touch (screen.rs)
    Screen,
    /// /dev/hom3/vsync: a slot holding this fd's last frame read
    Vsync(usize),
    /// /dev/input/event0: evdev multitouch
    Evdev,
    /// /dev/input/event1: the mouse as an evdev pointer (pointer.rs)
    Pointer,
    /// /dev/hom3/radio: the mesh radio's serial line (serial.rs)
    Radio,
    /// /dev/hom3/mesh: the HOM3 mesh link (mesh.rs)
    Mesh,
    /// /dev/hom3/rga: the 2D block for programs (rga.rs); shared, any thread
    Rga,
    /// /dev/hom3/hdmi: the monitor as a program's surface (hdmiout.rs); exclusive
    Hdmi,
}

#[derive(Clone, Copy)]
struct Fd {
    open: bool,
    kind: FdKind,
    pos: u64,
    nonblock: bool,
    append: bool,
}

const NO_FD: Fd = Fd { open: false, kind: FdKind::Console, pos: 0, nonblock: false, append: false };

fn fd_of(kind: FdKind) -> Fd {
    Fd { open: true, kind, pos: 0, nonblock: false, append: false }
}

struct State {
    fds: [Fd; MAX_FD],
    brk_base: usize,
    brk: usize,
    mmap_next: usize,
    stack_bottom: usize,
    unknown_logged: [u64; 16],
    card: Option<Card>,
    cwd: [u8; PM + 1],
    cwd_len: usize,
}

static mut TRACE: bool = false;

/// `trace on`: print every system call that fails (number -> -errno).
pub fn set_trace(on: bool) {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(TRACE), on) };
}

fn trace_on() -> bool {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(TRACE)) }
}

static mut INITIAL_CWD: [u8; PM + 1] = [0; PM + 1];
static mut INITIAL_CWD_LEN: usize = 0;

/// Working directory for the next program (`cd:/dir` prefix of a command).
pub fn set_initial_cwd(dir: &str) {
    let mut np = [0u8; PM + 1];
    let n = ramfs::normalize(dir, &mut np);
    unsafe {
        core::ptr::copy_nonoverlapping(np.as_ptr(), core::ptr::addr_of_mut!(INITIAL_CWD) as *mut u8, n);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(INITIAL_CWD_LEN), n);
    }
}

static mut S: State = State {
    fds: [NO_FD; MAX_FD],
    brk_base: 0,
    brk: 0,
    mmap_next: 0,
    stack_bottom: 0,
    unknown_logged: [0; 16],
    card: None,
    cwd: [0; PM + 1],
    cwd_len: 0,
};

fn st() -> &'static mut State {
    unsafe { &mut *core::ptr::addr_of_mut!(S) }
}

pub fn set_card(c: Card) {
    st().card = Some(c);
}

pub fn card() -> Option<Card> {
    st().card
}

/// New program: console on 0/1/2, heap from `heap_base`, mmap pool growing
/// down from `pool_top`, cwd "/".
pub fn reset(heap_base: usize, pool_top: usize, stack_bottom: usize, _stack_top: usize) {
    close_all();
    let s = st();
    for i in 0..3 {
        s.fds[i] = fd_of(FdKind::Console);
    }
    s.brk_base = heap_base;
    s.brk = heap_base;
    s.mmap_next = pool_top;
    pool_reset(heap_base);
    s.stack_bottom = stack_bottom;
    guards_on(stack_bottom);
    s.unknown_logged = [0; 16];
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(INITIAL_CWD_LEN)) };
    s.cwd[..n].copy_from_slice(unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(INITIAL_CWD) as *const u8, n) });
    s.cwd_len = n;
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(INITIAL_CWD_LEN), 0) };
}

/// Close every descriptor (sockets, pipes, epolls release their objects).
pub fn close_all() {
    for i in 0..MAX_FD {
        if st().fds[i].open {
            let _ = sys_close(i as u64);
        }
    }
}

fn user_slice(ptr: u64, len: u64) -> Option<&'static [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if proc::in_user(ptr as usize, len as usize) {
        Some(unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) })
    } else {
        None
    }
}

fn user_slice_mut(ptr: u64, len: u64) -> Option<&'static mut [u8]> {
    if len == 0 {
        return Some(&mut []);
    }
    if proc::in_user(ptr as usize, len as usize) {
        Some(unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len as usize) })
    } else {
        None
    }
}

fn cstr(ptr: u64) -> Option<&'static str> {
    let p = ptr as usize;
    if !proc::in_user(p, 1) {
        return None;
    }
    let mut n = 0usize;
    while n < 4096 && proc::in_user(p + n, 1) && unsafe { *((p + n) as *const u8) } != 0 {
        n += 1;
    }
    core::str::from_utf8(unsafe { core::slice::from_raw_parts(p as *const u8, n) }).ok()
}

fn rd_u32(ptr: u64) -> Option<u32> {
    let b = user_slice(ptr, 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn wr_u32(ptr: u64, v: u32) -> bool {
    match user_slice_mut(ptr, 4) {
        Some(b) => {
            b.copy_from_slice(&v.to_le_bytes());
            true
        }
        None => false,
    }
}

fn rd_u64(ptr: u64) -> Option<u64> {
    let b = user_slice(ptr, 8)?;
    Some(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
}

fn wr_u64(ptr: u64, v: u64) -> bool {
    match user_slice_mut(ptr, 8) {
        Some(b) => {
            b.copy_from_slice(&v.to_le_bytes());
            true
        }
        None => false,
    }
}

/// timespec at `ptr` -> milliseconds (rounded up); None for a null pointer.
fn ts_ms(ptr: u64) -> Option<u64> {
    if ptr == 0 {
        return None;
    }
    let sec = rd_u64(ptr)?;
    let nsec = rd_u64(ptr + 8)?;
    Some(sec.saturating_mul(1000).saturating_add((nsec + 999_999) / 1_000_000))
}

/// A program's bytes go above what is being typed there (typing.rs).
fn write_console(buf: &[u8]) {
    crate::typing::program(buf);
}

// ------------------------------------------------------------- paths
fn cwd() -> &'static str {
    let s = st();
    core::str::from_utf8(&s.cwd[..s.cwd_len]).unwrap_or("")
}

fn fd_dir_path(fd: u64) -> Option<&'static str> {
    match get_fd(fd)?.kind {
        FdKind::Dir(e) => Some(h3fs::path_of(&e)),
        FdKind::MemDir(id) => Some(ramfs::path_of(id)),
        _ => None,
    }
}

/// Absolute, normalized path bytes for a user path relative to `dirfd`.
fn norm_user(dirfd: u64, path: &str, out: &mut [u8; PM + 1]) -> usize {
    let mut joined = [0u8; 2 * (PM + 1) + 2];
    let mut jl = 0usize;
    if !path.starts_with('/') {
        let base: &str = if (dirfd as i32) == AT_FDCWD { cwd() } else { fd_dir_path(dirfd).unwrap_or(cwd()) };
        let bb = base.as_bytes();
        let n = bb.len().min(PM);
        joined[..n].copy_from_slice(&bb[..n]);
        jl = n;
        joined[jl] = b'/';
        jl += 1;
    }
    let pb = path.as_bytes();
    let n = pb.len().min(joined.len() - jl);
    joined[jl..jl + n].copy_from_slice(&pb[..n]);
    jl += n;
    let js = core::str::from_utf8(&joined[..jl]).unwrap_or("");
    ramfs::normalize(js, out)
}

#[derive(Clone, Copy)]
enum Node {
    Img(h3fs::Entry),
    Mem(usize),
    MemDir(usize),
    Media(media::Node),
    /// /dev/hom3/usb (read-only text; opened as a Rom)
    UsbInfo,
    /// /etc/hom3/caps.json on a board with no panel: the stage's file as the
    /// board has it (caps_text; opened as a Rom)
    Caps,
    Null,
    Zero,
    Random,
    Screen,
    Vsync,
    Evdev,
    Pointer,
    Rga,
    Hdmi,
    Radio,
    Mesh,
    Missing,
}

/// What a normalized path names: the overlay first, then the image.
/// /media itself, as a media node (vol 0xFF marks it).
const MEDIA_TOP: media::Node = media::Node { vol: 0xFF, dir: true, first: 0, size: 0, nofat: false, root: true };

fn resolve_norm(np: &[u8], nofollow: bool) -> Node {
    // removable media for programs (media.rs): /media lists the volumes
    if np == b"media" {
        return Node::Media(MEDIA_TOP);
    }
    if np.len() > 6 && &np[..6] == b"media/" {
        return match media::lookup(&np[6..]) {
            Some(n) => Node::Media(n),
            None => Node::Missing,
        };
    }
    if np == b"dev/hom3/usb" {
        return Node::UsbInfo;
    }
    // what the board has, for the app and the engine: one program store is
    // built for every board, so on a board with no panel the stage's
    // caps.json is read with its panel and touch entries as the board has them
    if np == CAPS_PATH && crate::board::panel().is_none() {
        return Node::Caps;
    }
    if np == b"dev/hom3/radio" || np == b"dev/ttyUSB0" || np == b"dev/ttyACM0" {
        return Node::Radio;
    }
    if np == b"dev/hom3/mesh" {
        return Node::Mesh;
    }
    if np == b"dev/null" {
        return Node::Null;
    }
    if np == b"dev/zero" {
        return Node::Zero;
    }
    if np == b"dev/urandom" || np == b"dev/random" {
        return Node::Random;
    }
    // screen, vsync and touch for programs (screen.rs)
    if np == b"dev/hom3/screen" {
        return Node::Screen;
    }
    if np == b"dev/hom3/vsync" {
        return Node::Vsync;
    }
    if np == b"dev/input/event0" {
        return Node::Evdev;
    }
    if np == b"dev/input/event1" {
        return Node::Pointer;
    }
    // the 2D block, only when the boot self-test proved it (rga.rs)
    if np == b"dev/hom3/rga" {
        return if crate::rga::available() { Node::Rga } else { Node::Missing };
    }
    if np == b"dev/hom3/hdmi" {
        return Node::Hdmi;
    }
    if let Some(id) = ramfs::find(np) {
        if let Some(n) = ramfs::node(id) {
            match n.kind {
                ramfs::Kind::File => return Node::Mem(id),
                ramfs::Kind::Dir => return Node::MemDir(id),
                ramfs::Kind::Whiteout => return Node::Missing,
                _ => {}
            }
        }
    }
    let s = core::str::from_utf8(np).unwrap_or("");
    if let Some(e) = h3fs::resolve(s, nofollow) {
        return Node::Img(e);
    }
    if np.is_empty() {
        return Node::Img(h3fs::root());
    }
    Node::Missing
}

/// struct stat (arm64): st_mode @16, st_nlink @20, st_size @48, st_blksize @56, st_blocks @64.
fn fill_stat(buf: &mut [u8], mode: u32, size: u64, ino: u64) {
    for b in buf.iter_mut() {
        *b = 0;
    }
    buf[8..16].copy_from_slice(&ino.to_le_bytes());
    buf[16..20].copy_from_slice(&mode.to_le_bytes());
    buf[20..24].copy_from_slice(&1u32.to_le_bytes());
    buf[48..56].copy_from_slice(&size.to_le_bytes());
    buf[56..60].copy_from_slice(&4096u32.to_le_bytes());
    buf[64..72].copy_from_slice(&((size + 511) / 512).to_le_bytes());
}

fn stat_entry(buf: &mut [u8], e: &h3fs::Entry) {
    let (mode, size) = match e.kind {
        Kind::File => (0o100000 | (e.mode & 0o7777).max(0o444), e.size),
        Kind::Dir => (0o040000 | (e.mode & 0o7777).max(0o555), 4096),
        Kind::Symlink => (0o120777, h3fs::target_of(e).len() as u64),
    };
    fill_stat(buf, mode, size, (e.data_off / 512) + 10);
}

fn stat_node(buf: &mut [u8], n: &Node) -> i64 {
    match n {
        Node::Img(e) => stat_entry(buf, e),
        Node::Mem(id) => fill_stat(buf, 0o100644, ramfs::size(*id) as u64, *id as u64 + 100_000),
        Node::MemDir(id) => fill_stat(buf, 0o040755, 4096, *id as u64 + 100_000),
        Node::Media(n) => media_stat(buf, n),
        Node::UsbInfo => fill_stat(buf, 0o100444, usb_presence().len() as u64, 5),
        Node::Caps => fill_stat(buf, 0o100444, caps_text().len() as u64, 6),
        Node::Null | Node::Zero | Node::Random => fill_stat(buf, 0o020666, 0, 3),
        Node::Screen | Node::Vsync | Node::Evdev | Node::Pointer | Node::Rga | Node::Hdmi | Node::Radio | Node::Mesh => fill_stat(buf, 0o020660, 0, 4),
        Node::Missing => return -ENOENT,
    }
    0
}

// ------------------------------------------------------------- fds
fn get_fd(fd: u64) -> Option<Fd> {
    match st().fds.get(fd as usize) {
        Some(f) if f.open => Some(*f),
        _ => None,
    }
}

fn alloc_fd_from(f: Fd, lo: usize) -> i64 {
    let s = st();
    for i in lo.max(3)..MAX_FD {
        if !s.fds[i].open {
            s.fds[i] = f;
            return i as i64;
        }
    }
    -EMFILE
}

fn alloc_fd(f: Fd) -> i64 {
    alloc_fd_from(f, 3)
}

/// Copy an image file into the overlay (first write to it).
fn copy_up(np: &[u8], e: &h3fs::Entry, keep_data: bool) -> Option<usize> {
    let id = ramfs::create_file(np)?;
    if !keep_data {
        return Some(id);
    }
    let c = st().card?;
    let mut buf = [0u8; 4096];
    let mut pos = 0u64;
    loop {
        let n = match h3fs::read_range(&c, e, pos, &mut buf) {
            Ok(n) => n,
            Err(_) => return None,
        };
        if n == 0 {
            break;
        }
        ramfs::write(id, pos as usize, &buf[..n])?;
        pos += n as u64;
    }
    Some(id)
}

fn sys_openat(dirfd: u64, path: u64, flags: u64) -> i64 {
    let name = match cstr(path) {
        Some(n) => n,
        None => return -EINVAL,
    };
    let mut npb = [0u8; PM + 1];
    let nl = norm_user(dirfd, name, &mut npb);
    let np = &npb[..nl];
    let acc = flags & 3;
    let wr = acc == 1 || acc == 2;
    let nonblock = flags & O_NONBLOCK != 0;
    let append = flags & O_APPEND != 0;
    // what is plugged in, for programs: a small read-only text, fresh at each open
    if np == b"dev/hom3/usb" {
        if wr {
            return -EROFS;
        }
        return alloc_fd(fd_of(FdKind::Rom(usb_presence())));
    }
    let node = resolve_norm(np, false);
    if flags & O_DIRECTORY != 0 {
        return match node {
            Node::Img(e) if e.kind == Kind::Dir => alloc_fd(fd_of(FdKind::Dir(e))),
            Node::MemDir(id) => alloc_fd(fd_of(FdKind::MemDir(id))),
            Node::Media(n) if n.dir => alloc_fd(fd_of(FdKind::MediaDir(n))),
            Node::Missing => -ENOENT,
            _ => -ENOTDIR,
        };
    }
    let mut f = match node {
        Node::Null => fd_of(FdKind::Null),
        Node::UsbInfo => fd_of(FdKind::Rom(usb_presence())),
        Node::Caps => {
            if wr {
                return -EROFS;
            }
            fd_of(FdKind::Rom(caps_text()))
        }
        Node::Zero => fd_of(FdKind::Zero),
        Node::Random => fd_of(FdKind::Random),
        Node::Screen => match crate::screen::claim() {
            Ok(()) => fd_of(FdKind::Screen),
            Err(e) => return e,
        },
        Node::Vsync => match crate::screen::vsync_open() {
            Ok(v) => fd_of(FdKind::Vsync(v)),
            Err(e) => return e,
        },
        Node::Evdev => fd_of(FdKind::Evdev),
        Node::Pointer => {
            crate::pointer::opened();
            fd_of(FdKind::Pointer)
        }
        Node::Radio => {
            if !crate::serial::present() {
                return -ENODEV;
            }
            if !crate::serial::raw_open() {
                return -16; // EBUSY: a HOM3 node on it, the mesh's (/dev/hom3/mesh)
            }
            fd_of(FdKind::Radio)
        }
        Node::Mesh => fd_of(FdKind::Mesh),
        Node::Rga => fd_of(FdKind::Rga),
        Node::Hdmi => match crate::hdmiout::claim() {
            Ok(()) => fd_of(FdKind::Hdmi),
            Err(e) => return e,
        },
        Node::Img(e) if e.kind == Kind::Dir => {
            if wr {
                return -EISDIR;
            }
            fd_of(FdKind::Dir(e))
        }
        Node::MemDir(id) => {
            if wr {
                return -EISDIR;
            }
            fd_of(FdKind::MemDir(id))
        }
        Node::Media(n) => {
            if n.dir {
                if wr {
                    return -EISDIR;
                }
                fd_of(FdKind::MediaDir(n))
            } else {
                if wr || flags & O_TRUNC != 0 {
                    return -EROFS;
                }
                fd_of(FdKind::Media(n))
            }
        }
        Node::Mem(id) => {
            if flags & O_CREAT != 0 && flags & O_EXCL != 0 {
                return -EEXIST;
            }
            if wr && flags & O_TRUNC != 0 {
                ramfs::truncate(id, 0);
            }
            fd_of(FdKind::Mem(id))
        }
        Node::Img(e) => {
            if e.kind != Kind::File {
                return -ENOENT;
            }
            if wr {
                if flags & O_CREAT != 0 && flags & O_EXCL != 0 {
                    return -EEXIST;
                }
                match copy_up(np, &e, flags & O_TRUNC == 0) {
                    Some(id) => fd_of(FdKind::Mem(id)),
                    None => return -ENOSPC,
                }
            } else {
                fd_of(FdKind::File(e))
            }
        }
        Node::Missing => {
            if flags & O_CREAT == 0 {
                return -ENOENT;
            }
            match ramfs::create_file(np) {
                Some(id) => fd_of(FdKind::Mem(id)),
                None => return -ENOSPC,
            }
        }
    };
    f.nonblock = nonblock;
    f.append = append;
    alloc_fd(f)
}

pub(crate) fn fill_random(buf: &mut [u8]) {
    crate::random::fill(buf);
}

/// Random numbers for a program, which may make a key from them: none (EIO)
/// while there is nothing to rely on (random.rs).
fn random_for_program(buf: &mut [u8]) -> i64 {
    if !crate::random::strong() {
        crate::random::refused();
        return -EIO;
    }
    fill_random(buf);
    buf.len() as i64
}

fn read_into(f: &mut Fd, buf: &mut [u8], at: Option<u64>, nonblock: bool, peek: bool) -> i64 {
    let pos = at.unwrap_or(f.pos);
    match f.kind {
        FdKind::Console => {
            if buf.is_empty() {
                return 0;
            }
            if sched::current() != 0 {
                return 0; // only the terminal thread owns the console
            }
            let mut n = 0;
            loop {
                if let Some(b) = crate::getb() {
                    buf[n] = b;
                    n += 1;
                    if n == buf.len() {
                        break;
                    }
                } else if n > 0 {
                    break;
                }
            }
            n as i64
        }
        FdKind::Rom(data) => {
            let p = pos as usize;
            let avail = data.len().saturating_sub(p);
            let n = avail.min(buf.len());
            buf[..n].copy_from_slice(&data[p..p + n]);
            if at.is_none() {
                f.pos += n as u64;
            }
            n as i64
        }
        FdKind::File(e) => {
            let c = match st().card {
                Some(c) => c,
                None => return -EBADF,
            };
            // the card read without the kernel lock: a big read takes seconds at the
            // card's speed, and every other core needs the lock for each interrupt
            // (cpu::unlock_all); only this call's buffer is touched meanwhile
            let held = if buf.len() >= LONG_READ { crate::cpu::unlock_all() } else { 0 };
            let r = h3fs::read_range(&c, &e, pos, buf);
            crate::cpu::relock(held);
            match r {
                Ok(n) => {
                    if at.is_none() {
                        f.pos += n as u64;
                    }
                    n as i64
                }
                Err(_) => -EBADF,
            }
        }
        FdKind::Mem(id) => {
            let n = ramfs::read(id, pos as usize, buf);
            if at.is_none() {
                f.pos += n as u64;
            }
            n as i64
        }
        FdKind::Media(m) => {
            let n = media::read(&m, pos, buf);
            if at.is_none() {
                f.pos += n as u64;
            }
            n as i64
        }
        FdKind::Dir(_) | FdKind::MemDir(_) | FdKind::MediaDir(_) => -EISDIR,
        FdKind::Null => 0,
        FdKind::Zero => {
            for b in buf.iter_mut() {
                *b = 0;
            }
            buf.len() as i64
        }
        FdKind::Random => random_for_program(buf),
        FdKind::Sock(id) => {
            if peek {
                let s = match net::sock(id) {
                    Some(s) => s,
                    None => return -EBADF,
                };
                if s.state != net::SState::Connected {
                    return -net::ENOTCONN;
                }
                let n = net::chan_peek(s.rx, buf);
                if n == 0 && !net::chan_eof(s.rx) && nonblock {
                    return -EAGAIN;
                }
                return n as i64;
            }
            net::recv(id, buf, nonblock || f.nonblock)
        }
        FdKind::PipeR(ch) | FdKind::Event(ch) => net::chan_read(ch, buf, nonblock || f.nonblock, None),
        FdKind::PipeW(_) | FdKind::Epoll(_) => -EBADF,
        FdKind::Screen | FdKind::Rga | FdKind::Hdmi => -EINVAL,
        FdKind::Vsync(v) => crate::screen::vsync_read(v, buf, nonblock || f.nonblock),
        FdKind::Evdev => crate::screen::touch_read(buf, nonblock || f.nonblock),
        FdKind::Pointer => crate::pointer::read(buf, nonblock || f.nonblock),
        FdKind::Radio => crate::serial::read(buf, nonblock || f.nonblock),
        FdKind::Mesh => crate::mesh::read(buf, nonblock || f.nonblock),
    }
}

fn sys_read(fd: u64, ptr: u64, len: u64, at: Option<u64>) -> i64 {
    let i = fd as usize;
    let mut f = match get_fd(fd) {
        Some(f) => f,
        None => return -EBADF,
    };
    let buf = match user_slice_mut(ptr, len) {
        Some(b) => b,
        None => return -EINVAL,
    };
    let r = read_into(&mut f, buf, at, false, false);
    if st().fds[i].open {
        st().fds[i].pos = f.pos;
    }
    r
}

fn iov(base_ptr: u64, i: u64) -> Option<(u64, u64)> {
    let e = user_slice(base_ptr + i * 16, 16)?;
    let base = u64::from_le_bytes([e[0], e[1], e[2], e[3], e[4], e[5], e[6], e[7]]);
    let len = u64::from_le_bytes([e[8], e[9], e[10], e[11], e[12], e[13], e[14], e[15]]);
    Some((base, len))
}

fn sys_readv(fd: u64, iovp: u64, cnt: u64) -> i64 {
    let mut total: i64 = 0;
    for i in 0..cnt.min(64) {
        let (base, len) = match iov(iovp, i) {
            Some(v) => v,
            None => return -EINVAL,
        };
        if len == 0 {
            continue;
        }
        let r = sys_read(fd, base, len, None);
        if r < 0 {
            return if total > 0 { total } else { r };
        }
        total += r;
        if (r as u64) < len {
            break;
        }
    }
    total
}

fn write_from(f: &mut Fd, buf: &[u8], at: Option<u64>, nonblock: bool) -> i64 {
    match f.kind {
        FdKind::Console => {
            write_console(buf);
            buf.len() as i64
        }
        FdKind::Radio => crate::serial::write(buf),
        FdKind::Mesh => crate::mesh::write(buf),
        FdKind::Null | FdKind::Zero | FdKind::Random => buf.len() as i64,
        FdKind::Mem(id) => {
            let pos = match at {
                Some(p) => p as usize,
                None => {
                    if f.append {
                        ramfs::size(id)
                    } else {
                        f.pos as usize
                    }
                }
            };
            match ramfs::write(id, pos, buf) {
                Some(n) => {
                    if at.is_none() {
                        f.pos = (pos + n) as u64;
                    }
                    n as i64
                }
                None => -ENOSPC,
            }
        }
        FdKind::Sock(id) => net::send(id, buf, nonblock || f.nonblock),
        FdKind::PipeW(ch) => net::chan_write(ch, buf, nonblock || f.nonblock),
        FdKind::Event(ch) => {
            if buf.len() < 8 {
                return -EINVAL;
            }
            if net::chan_space(ch) < 8 {
                return -EAGAIN;
            }
            net::chan_put(ch, &buf[..8]);
            net::chan_notify(ch);
            8
        }
        _ => -EBADF,
    }
}

fn sys_write(fd: u64, ptr: u64, len: u64, at: Option<u64>) -> i64 {
    let i = fd as usize;
    let mut f = match get_fd(fd) {
        Some(f) => f,
        None => return -EBADF,
    };
    let buf = match user_slice(ptr, len) {
        Some(b) => b,
        None => return -EINVAL,
    };
    let r = write_from(&mut f, buf, at, false);
    if st().fds[i].open {
        st().fds[i].pos = f.pos;
    }
    r
}

fn sys_writev(fd: u64, iovp: u64, cnt: u64) -> i64 {
    let mut total: i64 = 0;
    for i in 0..cnt.min(64) {
        let (base, len) = match iov(iovp, i) {
            Some(v) => v,
            None => return -EINVAL,
        };
        if len == 0 {
            continue;
        }
        let r = sys_write(fd, base, len, None);
        if r < 0 {
            return if total > 0 { total } else { r };
        }
        total += r;
        if (r as u64) < len {
            break;
        }
    }
    total
}

fn sys_close(fd: u64) -> i64 {
    let f = match get_fd(fd) {
        Some(f) => f,
        None => return -EBADF,
    };
    st().fds[fd as usize] = NO_FD;
    net::epoll_forget(fd as i32);
    match f.kind {
        FdKind::Sock(id) => net::close(id),
        FdKind::PipeR(ch) => net::chan_close_read(ch),
        FdKind::PipeW(ch) => net::chan_close_write(ch),
        FdKind::Event(ch) => {
            net::chan_close_read(ch);
            net::chan_close_write(ch);
        }
        FdKind::Epoll(id) => net::epoll_close(id),
        FdKind::Screen => crate::screen::drop_ref(),
        FdKind::Hdmi => crate::hdmiout::drop_ref(),
        FdKind::Radio => crate::serial::raw_close(),
        FdKind::Pointer => crate::pointer::closed(),
        FdKind::Vsync(v) => crate::screen::vsync_unref(v),
        _ => {}
    }
    0
}

fn dup_refs(f: &Fd) {
    match f.kind {
        FdKind::Sock(id) => net::sock_ref(id),
        FdKind::PipeR(ch) => net::chan_ref_read(ch),
        FdKind::PipeW(ch) => net::chan_ref_write(ch),
        FdKind::Event(ch) => {
            net::chan_ref_read(ch);
            net::chan_ref_write(ch);
        }
        FdKind::Screen => crate::screen::add_ref(),
        FdKind::Hdmi => crate::hdmiout::add_ref(),
        FdKind::Radio => {
            let _ = crate::serial::raw_open();
        }
        FdKind::Vsync(v) => crate::screen::vsync_ref(v),
        _ => {}
    }
}

fn sys_dup(fd: u64) -> i64 {
    match get_fd(fd) {
        Some(f) => {
            let r = alloc_fd(f);
            if r >= 0 {
                dup_refs(&f);
            }
            r
        }
        None => -EBADF,
    }
}

fn sys_dup3(fd: u64, newfd: u64) -> i64 {
    let f = match get_fd(fd) {
        Some(f) => f,
        None => return -EBADF,
    };
    if newfd as usize >= MAX_FD {
        return -EBADF;
    }
    if newfd == fd {
        return newfd as i64;
    }
    if st().fds[newfd as usize].open {
        let _ = sys_close(newfd);
    }
    st().fds[newfd as usize] = f;
    dup_refs(&f);
    newfd as i64
}

fn sys_lseek(fd: u64, off: u64, whence: u64) -> i64 {
    let i = fd as usize;
    let f = match get_fd(fd) {
        Some(f) => f,
        None => return -EBADF,
    };
    let size = match f.kind {
        FdKind::Rom(d) => d.len() as i64,
        FdKind::File(e) => e.size as i64,
        FdKind::Mem(id) => ramfs::size(id) as i64,
        FdKind::Media(m) => m.size as i64,
        FdKind::Dir(_) | FdKind::MemDir(_) | FdKind::MediaDir(_) | FdKind::Null | FdKind::Zero | FdKind::Random => 0,
        FdKind::Console => return -EINVAL,
        _ => return -ESPIPE,
    };
    let off = off as i64;
    let new = match whence {
        0 => off,
        1 => f.pos as i64 + off,
        2 => size + off,
        _ => return -EINVAL,
    };
    if new < 0 {
        return -EINVAL;
    }
    st().fds[i].pos = new as u64;
    new
}

fn sys_fstat(fd: u64, ptr: u64) -> i64 {
    let f = match get_fd(fd) {
        Some(f) => f,
        None => return -EBADF,
    };
    let buf = match user_slice_mut(ptr, 128) {
        Some(b) => b,
        None => return -EINVAL,
    };
    match f.kind {
        FdKind::Console => fill_stat(buf, 0o020666, 0, 1),
        FdKind::Rom(d) => fill_stat(buf, 0o100444, d.len() as u64, 2),
        FdKind::File(e) | FdKind::Dir(e) => stat_entry(buf, &e),
        FdKind::Mem(id) => fill_stat(buf, 0o100644, ramfs::size(id) as u64, id as u64 + 100_000),
        FdKind::MemDir(id) => fill_stat(buf, 0o040755, 4096, id as u64 + 100_000),
        FdKind::Media(m) | FdKind::MediaDir(m) => media_stat(buf, &m),
        FdKind::Null | FdKind::Zero | FdKind::Random => fill_stat(buf, 0o020666, 0, 3),
        FdKind::Sock(id) => fill_stat(buf, 0o140777, 0, 200_000 + id as u64),
        FdKind::PipeR(ch) | FdKind::PipeW(ch) | FdKind::Event(ch) => fill_stat(buf, 0o010600, 0, 300_000 + ch as u64),
        FdKind::Epoll(id) => fill_stat(buf, 0o010600, 0, 400_000 + id as u64),
        FdKind::Screen | FdKind::Vsync(_) | FdKind::Evdev | FdKind::Pointer | FdKind::Rga | FdKind::Hdmi | FdKind::Radio | FdKind::Mesh => fill_stat(buf, 0o020660, 0, 4),
    }
    0
}

fn sys_newfstatat(dirfd: u64, path: u64, ptr: u64, flags: u64) -> i64 {
    let name = match cstr(path) {
        Some(n) => n,
        None => return -EINVAL,
    };
    if name.is_empty() && flags & AT_EMPTY_PATH != 0 {
        return sys_fstat(dirfd, ptr);
    }
    let buf = match user_slice_mut(ptr, 128) {
        Some(b) => b,
        None => return -EINVAL,
    };
    let mut npb = [0u8; PM + 1];
    let nl = norm_user(dirfd, name, &mut npb);
    let node = resolve_norm(&npb[..nl], flags & AT_SYMLINK_NOFOLLOW != 0);
    stat_node(buf, &node)
}

fn sys_faccessat(dirfd: u64, path: u64) -> i64 {
    let name = match cstr(path) {
        Some(n) => n,
        None => return -EINVAL,
    };
    let mut npb = [0u8; PM + 1];
    let nl = norm_user(dirfd, name, &mut npb);
    match resolve_norm(&npb[..nl], false) {
        Node::Missing => -ENOENT,
        _ => 0,
    }
}

fn sys_readlinkat(dirfd: u64, path: u64, ptr: u64, len: u64) -> i64 {
    let name = match cstr(path) {
        Some(n) => n,
        None => return -EINVAL,
    };
    let buf = match user_slice_mut(ptr, len) {
        Some(b) => b,
        None => return -EINVAL,
    };
    let mut npb = [0u8; PM + 1];
    let nl = norm_user(dirfd, name, &mut npb);
    match resolve_norm(&npb[..nl], true) {
        Node::Img(e) if e.kind == Kind::Symlink => {
            let t = h3fs::target_of(&e).as_bytes();
            let n = t.len().min(buf.len());
            buf[..n].copy_from_slice(&t[..n]);
            n as i64
        }
        Node::Missing => -ENOENT,
        _ => -EINVAL,
    }
}

/// One linux_dirent64 record: ino u64, off u64, reclen u16, type u8, name\0.
fn put_dirent(buf: &mut [u8], out: usize, ino: u64, off: u64, dtype: u8, name: &[u8]) -> Option<usize> {
    let reclen = (19 + name.len() + 1 + 7) & !7;
    if out + reclen > buf.len() {
        return None;
    }
    let rec = &mut buf[out..out + reclen];
    for b in rec.iter_mut() {
        *b = 0;
    }
    rec[0..8].copy_from_slice(&ino.to_le_bytes());
    rec[8..16].copy_from_slice(&off.to_le_bytes());
    rec[16..18].copy_from_slice(&(reclen as u16).to_le_bytes());
    rec[18] = dtype;
    rec[19..19 + name.len()].copy_from_slice(name);
    Some(reclen)
}

/// Directory listing merged from the image and the overlay. `pos` is the
/// cursor (image entry index, then IMG_DONE + overlay node index).
fn dents(dnp: &[u8], pos: u64, buf: &mut [u8]) -> (usize, u64) {
    let mut out = 0usize;
    let mut pos = pos;
    let dstr = core::str::from_utf8(dnp).unwrap_or("");
    let image_has = dnp.is_empty() || matches!(h3fs::lookup_norm(dnp), Some((_, e)) if e.kind == Kind::Dir);
    if pos < IMG_DONE && image_has && h3fs::mounted() {
        let mut cursor = if pos == 0 { h3fs::child_start(dnp) } else { pos as usize };
        loop {
            let idx = match h3fs::next_child(dstr, cursor) {
                Some(k) => k,
                None => {
                    pos = IMG_DONE;
                    break;
                }
            };
            let e = match h3fs::entry(idx) {
                Some(e) => e,
                None => {
                    pos = IMG_DONE;
                    break;
                }
            };
            cursor = idx + 1;
            // hidden by a whiteout?
            if let Some(id) = ramfs::find(h3fs::path_of(&e).as_bytes()) {
                if let Some(n) = ramfs::node(id) {
                    if n.kind == ramfs::Kind::Whiteout {
                        continue;
                    }
                }
            }
            let name = h3fs::name_of(&e).as_bytes();
            let dtype = match e.kind {
                Kind::File => 8,
                Kind::Dir => 4,
                Kind::Symlink => 10,
            };
            match put_dirent(buf, out, idx as u64 + 10, cursor as u64, dtype, name) {
                Some(n) => out += n,
                None => return (out, idx as u64),
            }
        }
    } else if pos < IMG_DONE {
        pos = IMG_DONE;
    }
    let mut cursor = (pos - IMG_DONE) as usize;
    loop {
        let idx = match ramfs::next_child(dnp, cursor) {
            Some(k) => k,
            None => break,
        };
        cursor = idx + 1;
        let n = match ramfs::node(idx) {
            Some(n) => n,
            None => continue,
        };
        // the image already listed it under the same name
        if image_has && h3fs::lookup_norm(&n.path[..n.plen]).is_some() {
            continue;
        }
        let dtype = if n.kind == ramfs::Kind::Dir { 4 } else { 8 };
        let name = ramfs::name_of(idx).as_bytes();
        match put_dirent(buf, out, idx as u64 + 100_000, IMG_DONE + cursor as u64, dtype, name) {
            Some(k) => out += k,
            None => return (out, IMG_DONE + idx as u64),
        }
    }
    (out, IMG_DONE + cursor as u64)
}

fn sys_getdents64(fd: u64, ptr: u64, len: u64) -> i64 {
    let i = fd as usize;
    let f = match get_fd(fd) {
        Some(f) => f,
        None => return -EBADF,
    };
    let buf = match user_slice_mut(ptr, len) {
        Some(b) => b,
        None => return -EINVAL,
    };
    if let FdKind::MediaDir(m) = f.kind {
        let (out, newpos) = media_dents(&m, f.pos, buf);
        st().fds[i].pos = newpos;
        return out as i64;
    }
    let dpath: &str = match f.kind {
        FdKind::Dir(e) => h3fs::path_of(&e),
        FdKind::MemDir(id) => ramfs::path_of(id),
        _ => return -ENOTDIR,
    };
    let (out, newpos) = dents(dpath.as_bytes(), f.pos, buf);
    st().fds[i].pos = newpos;
    out as i64
}

const CAPS_PATH: &[u8] = b"etc/hom3/caps.json";
static mut CAPS: [u8; 512] = [0; 512];

/// /etc/hom3/caps.json on a board with no panel (board::panel): the
/// stage's file, read from the image at each open, with the value of its
/// "panel" key made null and its "touch" key made false (board::touch): the
/// stage builds one program store for every board, and the board says what
/// it has. Every other byte as the stage wrote it. With no stage file, or one
/// that does not fit, the same keys alone. (In a virtual machine "board" says
/// that it is one.)
fn caps_text() -> &'static [u8] {
    let out = unsafe { &mut *core::ptr::addr_of_mut!(CAPS) };
    let mut src = [0u8; 448];
    let mut n = 0usize;
    if let (Some(c), Some(e)) = (st().card, h3fs::resolve("etc/hom3/caps.json", false)) {
        if e.kind != Kind::Dir && (e.size as usize) <= src.len() {
            if let Ok(got) = h3fs::read_range(&c, &e, 0, &mut src) {
                n = got.min(e.size as usize);
            }
        }
    }
    let len = match patch_caps(&src[..n], out) {
        Some(l) if n > 0 => l,
        _ => {
            let fb: &[u8] = if crate::board::touch().is_some() {
                b"{\"os\": \"HOM3OS\", \"touch\": true, \"panel\": null}\n"
            } else {
                b"{\"os\": \"HOM3OS\", \"touch\": false, \"panel\": null}\n"
            };
            out[..fb.len()].copy_from_slice(fb);
            fb.len()
        }
    };
    unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(CAPS) as *const u8, len) }
}

/// The stage's caps.json into `out` with the value of "panel" replaced by
/// null and, with no touch controller on the board, a true "touch" by false.
/// None when it does not fit (or names no panel to replace).
fn patch_caps(src: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut o = 0usize;
    let mut i = 0usize;
    let mut seen_panel = false;
    let put = |out: &mut [u8], o: &mut usize, b: &[u8]| -> Option<()> {
        if *o + b.len() > out.len() {
            return None;
        }
        out[*o..*o + b.len()].copy_from_slice(b);
        *o += b.len();
        Some(())
    };
    while i < src.len() {
        let rest = &src[i..];
        let key = if rest.starts_with(b"\"panel\"") {
            7
        } else if rest.starts_with(b"\"touch\"") && crate::board::touch().is_none() {
            7
        } else if crate::board::VM && rest.starts_with(b"\"board\"") {
            7
        } else {
            0
        };
        if key == 0 {
            put(out, &mut o, &src[i..i + 1])?;
            i += 1;
            continue;
        }
        let what = rest[1];
        // the key, the colon and the spaces as written
        let mut j = i + key;
        while j < src.len() && (src[j] == b' ' || src[j] == b':') {
            j += 1;
        }
        put(out, &mut o, &src[i..j])?;
        // the value: an object or array to its match, else a word
        let mut k = j;
        if k < src.len() && (src[k] == b'{' || src[k] == b'[') {
            let mut depth = 0i32;
            while k < src.len() {
                match src[k] {
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            k += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                k += 1;
            }
        } else if k < src.len() && src[k] == b'"' {
            k += 1;
            while k < src.len() && src[k] != b'"' {
                k += 1;
            }
            k += 1;
        } else {
            while k < src.len() && src[k].is_ascii_alphanumeric() {
                k += 1;
            }
        }
        match what {
            b'p' => {
                put(out, &mut o, b"null")?;
                seen_panel = true;
            }
            b'b' => put(out, &mut o, b"\"a virtual machine\"")?,
            _ => put(out, &mut o, b"false")?,
        }
        i = k;
    }
    if seen_panel {
        Some(o)
    } else {
        None
    }
}

/// /dev/hom3/usb: "keyboard", "mouse", "storage /media/usbN" lines, one per
/// kind present, generated into a fixed buffer at each open.
static mut USB_PRESENCE: [u8; 160] = [0; 160];

fn usb_presence() -> &'static [u8] {
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(USB_PRESENCE) };
    let n = crate::usb::presence_text(buf);
    unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(USB_PRESENCE) as *const u8, n) }
}

/// stat for a media node: read-only files and directories.
fn media_stat(buf: &mut [u8], n: &media::Node) {
    let ino = 500_000 + n.vol as u64 * 1000 + n.first as u64;
    if n.dir {
        fill_stat(buf, 0o040555, 4096, ino);
    } else {
        fill_stat(buf, 0o100444, n.size, ino);
    }
}

/// Directory entries of a media directory from index `pos`: /media lists the
/// volumes as usb1..usb4; a volume's directories list their long names.
fn media_dents(d: &media::Node, pos: u64, buf: &mut [u8]) -> (usize, u64) {
    let mut out = 0usize;
    let mut idx = pos;
    if d.vol == 0xFF {
        while idx < media::MAX_MEDIA as u64 {
            if media::volume(idx as usize).is_some() {
                let name = [b'u', b's', b'b', b'1' + idx as u8];
                match put_dirent(buf, out, 500_000 + idx, idx + 1, 4, &name) {
                    Some(n) => out += n,
                    None => return (out, idx),
                }
            }
            idx += 1;
        }
        return (out, idx);
    }
    loop {
        let e = match media::entry_at(d, idx as u32) {
            Some(e) => e,
            None => return (out, idx),
        };
        let ino = 500_000 + e.node.vol as u64 * 1000 + e.node.first as u64;
        match put_dirent(buf, out, ino, idx + 1, if e.node.dir { 4 } else { 8 }, &e.name[..e.len]) {
            Some(n) => out += n,
            None => return (out, idx),
        }
        idx += 1;
    }
}

fn sys_mkdirat(dirfd: u64, path: u64) -> i64 {
    let name = match cstr(path) {
        Some(n) => n,
        None => return -EINVAL,
    };
    let mut npb = [0u8; PM + 1];
    let nl = norm_user(dirfd, name, &mut npb);
    let np = &npb[..nl];
    if nl == 0 {
        return -EEXIST;
    }
    match resolve_norm(np, false) {
        Node::Missing => {}
        _ => return -EEXIST,
    }
    match ramfs::mkdir(np) {
        Some(_) => 0,
        None => -ENOSPC,
    }
}

fn sys_unlinkat(dirfd: u64, path: u64, flags: u64) -> i64 {
    let name = match cstr(path) {
        Some(n) => n,
        None => return -EINVAL,
    };
    let mut npb = [0u8; PM + 1];
    let nl = norm_user(dirfd, name, &mut npb);
    let np = &npb[..nl];
    let in_image = h3fs::lookup_norm(np).is_some();
    match resolve_norm(np, true) {
        Node::Mem(id) => {
            if flags & AT_REMOVEDIR != 0 {
                return -ENOTDIR;
            }
            ramfs::remove(id, in_image);
            0
        }
        Node::MemDir(id) => {
            if flags & AT_REMOVEDIR == 0 {
                return -EISDIR;
            }
            if ramfs::has_children(np) {
                return -ENOTEMPTY;
            }
            ramfs::remove(id, in_image);
            0
        }
        Node::Img(e) => {
            if e.kind == Kind::Dir {
                return if flags & AT_REMOVEDIR != 0 { -EROFS } else { -EISDIR };
            }
            if ramfs::whiteout(np) {
                0
            } else {
                -ENOSPC
            }
        }
        Node::Missing => -ENOENT,
        _ => -EPERM,
    }
}

fn sys_renameat(olddirfd: u64, old: u64, newdirfd: u64, new: u64) -> i64 {
    let oname = match cstr(old) {
        Some(n) => n,
        None => return -EINVAL,
    };
    let nname = match cstr(new) {
        Some(n) => n,
        None => return -EINVAL,
    };
    let mut ob = [0u8; PM + 1];
    let ol = norm_user(olddirfd, oname, &mut ob);
    let mut nb = [0u8; PM + 1];
    let nl = norm_user(newdirfd, nname, &mut nb);
    let onp = &ob[..ol];
    let nnp = &nb[..nl];
    if nl == 0 || ol == 0 {
        return -EINVAL;
    }
    let old_in_image = h3fs::lookup_norm(onp).is_some();
    match resolve_norm(onp, true) {
        Node::Mem(id) => {
            if let Node::MemDir(_) = resolve_norm(nnp, true) {
                return -EISDIR;
            }
            if !ramfs::rename(id, nnp) {
                return -ENOSPC;
            }
            if old_in_image {
                ramfs::whiteout(onp);
            }
            0
        }
        Node::Img(e) => {
            if e.kind != Kind::File {
                return -EROFS;
            }
            match copy_up(nnp, &e, true) {
                Some(_) => {
                    ramfs::whiteout(onp);
                    0
                }
                None => -ENOSPC,
            }
        }
        Node::MemDir(id) => {
            if ramfs::has_children(onp) {
                return -ENOTEMPTY;
            }
            if ramfs::rename(id, nnp) {
                0
            } else {
                -ENOSPC
            }
        }
        Node::Missing => -ENOENT,
        _ => -EPERM,
    }
}

fn sys_ftruncate(fd: u64, len: u64) -> i64 {
    match get_fd(fd) {
        Some(f) => match f.kind {
            FdKind::Mem(id) => {
                if ramfs::truncate(id, len as usize) {
                    0
                } else {
                    -ENOSPC
                }
            }
            FdKind::File(_) | FdKind::Rom(_) => -EROFS,
            _ => -EINVAL,
        },
        None => -EBADF,
    }
}

fn sys_truncate(path: u64, len: u64) -> i64 {
    let name = match cstr(path) {
        Some(n) => n,
        None => return -EINVAL,
    };
    let mut npb = [0u8; PM + 1];
    let nl = norm_user(AT_FDCWD as u64, name, &mut npb);
    let np = &npb[..nl];
    match resolve_norm(np, false) {
        Node::Mem(id) => {
            if ramfs::truncate(id, len as usize) {
                0
            } else {
                -ENOSPC
            }
        }
        Node::Img(e) if e.kind == Kind::File => match copy_up(np, &e, len != 0) {
            Some(id) => {
                ramfs::truncate(id, len as usize);
                0
            }
            None => -ENOSPC,
        },
        Node::Missing => -ENOENT,
        _ => -EISDIR,
    }
}

fn set_cwd(np: &[u8]) -> i64 {
    match resolve_norm(np, false) {
        Node::Img(e) if e.kind == Kind::Dir => {}
        Node::MemDir(_) => {}
        Node::Missing => return -ENOENT,
        _ => return -ENOTDIR,
    }
    let s = st();
    s.cwd[..np.len()].copy_from_slice(np);
    s.cwd_len = np.len();
    0
}

fn sys_chdir(path: u64) -> i64 {
    let name = match cstr(path) {
        Some(n) => n,
        None => return -EINVAL,
    };
    let mut npb = [0u8; PM + 1];
    let nl = norm_user(AT_FDCWD as u64, name, &mut npb);
    set_cwd(&npb[..nl])
}

fn sys_fchdir(fd: u64) -> i64 {
    match fd_dir_path(fd) {
        Some(p) => {
            let mut npb = [0u8; PM + 1];
            let nl = ramfs::normalize(p, &mut npb);
            set_cwd(&npb[..nl])
        }
        None => -ENOTDIR,
    }
}

fn sys_getcwd(ptr: u64, len: u64) -> i64 {
    let buf = match user_slice_mut(ptr, len) {
        Some(b) => b,
        None => return -EINVAL,
    };
    let c = cwd().as_bytes();
    if buf.len() < c.len() + 2 {
        return -EINVAL;
    }
    buf[0] = b'/';
    buf[1..1 + c.len()].copy_from_slice(c);
    buf[1 + c.len()] = 0;
    (c.len() + 2) as i64
}

fn sys_fcntl(fd: u64, cmd: u64, arg: u64) -> i64 {
    let i = fd as usize;
    let f = match get_fd(fd) {
        Some(f) => f,
        None => return -EBADF,
    };
    match cmd {
        0 | 1030 => {
            let r = alloc_fd_from(f, arg as usize);
            if r >= 0 {
                dup_refs(&f);
            }
            r
        }
        1 | 2 => 0,
        3 => {
            let mut fl: u64 = 2; // O_RDWR
            if f.nonblock {
                fl |= O_NONBLOCK;
            }
            if f.append {
                fl |= O_APPEND;
            }
            fl as i64
        }
        4 => {
            st().fds[i].nonblock = arg & O_NONBLOCK != 0;
            st().fds[i].append = arg & O_APPEND != 0;
            0
        }
        5 | 36 => {
            // F_GETLK / F_OFD_GETLK: one process on this machine, so no lock
            // ever conflicts: report F_UNLCK in l_type (struct flock, offset 0)
            if let Some(b) = user_slice_mut(arg, 2) {
                b.copy_from_slice(&2u16.to_le_bytes());
            }
            0
        }
        6 | 7 | 37 | 38 => 0, // F_SETLK, F_SETLKW and the OFD forms: always granted
        _ => 0,
    }
}

fn sys_ioctl(fd: u64, req: u64, arg: u64) -> i64 {
    // musl declares ioctl(int, int, ...): a request with bit 31 set (every
    // _IOR/_IOWR number) arrives sign-extended. Linux takes the low 32 bits.
    let req = req & 0xFFFF_FFFF;
    let i = fd as usize;
    let f = match get_fd(fd) {
        Some(f) => f,
        None => return -EBADF,
    };
    match req {
        0x5421 => {
            // FIONBIO
            let v = rd_u32(arg).unwrap_or(0);
            st().fds[i].nonblock = v != 0;
            0
        }
        _ if matches!(f.kind, FdKind::Screen) => crate::screen::screen_ioctl(req, arg),
        _ if matches!(f.kind, FdKind::Rga) => crate::rga::ioctl(req, arg),
        _ if matches!(f.kind, FdKind::Hdmi) => crate::hdmiout::ioctl(req, arg),
        _ if matches!(f.kind, FdKind::Evdev) => crate::screen::evdev_ioctl(req, arg),
        _ if matches!(f.kind, FdKind::Pointer) => crate::pointer::ioctl(req, arg),
        _ if matches!(f.kind, FdKind::Radio) => crate::serial::ioctl(req, arg),
        _ if matches!(f.kind, FdKind::Mesh) => crate::mesh::ioctl(req, arg),
        0x541B => {
            // FIONREAD
            let n = match f.kind {
                FdKind::Sock(id) => match net::sock(id) {
                    Some(s) if s.state == net::SState::Connected => net::chan_count(s.rx),
                    _ => 0,
                },
                FdKind::PipeR(ch) | FdKind::Event(ch) => net::chan_count(ch),
                FdKind::Mem(id) => ramfs::size(id).saturating_sub(f.pos as usize),
                _ => 0,
            };
            if wr_u32(arg, n as u32) {
                0
            } else {
                -EINVAL
            }
        }
        _ => -ENOTTY,
    }
}

// ------------------------------------------------------------- memory
// The pool between the program's heap and POOL_TOP is page-allocated with a
// bitmap: mmap takes the highest free run, munmap gives pages back (musl's
// malloc, thread stacks and Python's arenas churn through mmap/munmap), brk
// grows the heap upward as long as it stays below the lowest mapping.
const PAGE: usize = 4096;
const POOL_PAGES: usize = (proc::POOL_TOP - proc::BIG_BASE) / PAGE;
const POOL_WORDS: usize = POOL_PAGES / 64;
static mut POOL_BITS: [u64; POOL_WORDS] = [0; POOL_WORDS];
static mut POOL_USED_PAGES: usize = 0;
static mut MEM_REFUSALS: u32 = 0;

fn pool_bits() -> &'static mut [u64; POOL_WORDS] {
    unsafe { &mut *core::ptr::addr_of_mut!(POOL_BITS) }
}

fn page_of(addr: usize) -> usize {
    (addr - proc::BIG_BASE) / PAGE
}

fn pool_set(first: usize, n: usize, used: bool) {
    let b = pool_bits();
    let mut delta: isize = 0;
    for p in first..(first + n).min(POOL_PAGES) {
        let (w, bit) = (p / 64, 1u64 << (p % 64));
        let was = b[w] & bit != 0;
        if used && !was {
            b[w] |= bit;
            delta += 1;
        } else if !used && was {
            b[w] &= !bit;
            delta -= 1;
        }
    }
    unsafe {
        let u = core::ptr::addr_of_mut!(POOL_USED_PAGES);
        core::ptr::write_volatile(u, (core::ptr::read_volatile(u) as isize + delta).max(0) as usize);
    }
}

fn pool_is_used(p: usize) -> bool {
    pool_bits()[p / 64] & (1u64 << (p % 64)) != 0
}

/// Highest run of `n` free pages whose start stays above `floor`.
fn pool_find(n: usize, floor: usize) -> Option<usize> {
    let b = pool_bits();
    let mut run = 0usize;
    let mut p = POOL_PAGES;
    while p > floor {
        p -= 1;
        if p % 64 == 63 && b[p / 64] == u64::MAX && p >= 63 {
            run = 0;
            p -= 63;
            continue;
        }
        if pool_is_used(p) {
            run = 0;
        } else {
            run += 1;
            if run == n {
                return Some(p);
            }
        }
    }
    None
}

/// Lowest used page (the floor for brk), or POOL_PAGES when none.
fn pool_lowest_used(from: usize) -> usize {
    let b = pool_bits();
    let mut p = from;
    while p < POOL_PAGES {
        if p % 64 == 0 && b[p / 64] == 0 {
            p += 64;
            continue;
        }
        if pool_is_used(p) {
            return p;
        }
        p += 1;
    }
    POOL_PAGES
}

/// Called by reset(): the program's own pages are taken, the rest is free.
fn pool_reset(heap_base: usize) {
    for w in pool_bits().iter_mut() {
        *w = 0;
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(POOL_USED_PAGES), 0) };
    if heap_base > proc::BIG_BASE {
        pool_set(0, page_of(heap_base.min(proc::POOL_TOP)), true);
    }
}

pub fn pool_stats() -> (usize, usize, usize) {
    let used = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(POOL_USED_PAGES)) };
    let brk = st().brk.saturating_sub(st().brk_base);
    let refusals = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(MEM_REFUSALS)) } as usize;
    (used * PAGE / (1024 * 1024), brk / (1024 * 1024), refusals)
}

fn mem_refused(what: &str, bytes: usize) {
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(MEM_REFUSALS)) };
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(MEM_REFUSALS), n + 1) };
    if n < 8 {
        let (pool_mb, brk_mb, _) = pool_stats();
        crate::puts("[mem] ");
        crate::puts(what);
        crate::puts(" of ");
        crate::put_u64((bytes / 1024) as u64);
        crate::puts(" KB refused: heap ");
        crate::put_u64(brk_mb as u64);
        crate::puts(" MB, mappings ");
        crate::put_u64(pool_mb as u64);
        crate::puts(" MB of ");
        crate::put_u64(((proc::POOL_TOP - proc::BIG_BASE) / (1024 * 1024)) as u64);
        crate::puts("\n");
    }
}

fn sys_brk(addr: u64) -> i64 {
    let s = st();
    if addr == 0 {
        return s.brk as i64;
    }
    let a = addr as usize;
    if a < s.brk_base {
        return s.brk as i64;
    }
    if a > s.brk {
        let lowest = proc::BIG_BASE + pool_lowest_used(page_of((s.brk + PAGE - 1) & !(PAGE - 1))) * PAGE;
        if a > lowest.saturating_sub(0x10000) {
            mem_refused("brk", a - s.brk);
            return s.brk as i64;
        }
        unsafe { core::ptr::write_bytes(s.brk as *mut u8, 0, a - s.brk) };
    }
    s.brk = a;
    a as i64
}

// ---- guard pages (mmu.rs): the guarded area at the top of the pool ----------
// Anonymous PROT_NONE mappings go here, where PROT_NONE is real: musl reserves
// a thread's stack and its guard with mmap(PROT_NONE) and then mprotects the
// stack part read-write, so the guard page stays absent and a thread that runs
// off its stack faults (exc.rs reports it and ends the program) instead of
// writing into the memory below. The area is reserved in the pool so ordinary
// mappings never land in it; when it is full, PROT_NONE mappings fall back to
// ordinary (always present) pool pages, as before.
const GA_BASE: usize = crate::mmu::GUARD_BASE as usize;
const GA_TOP: usize = crate::mmu::GUARD_TOP as usize;
const GA_PAGES: usize = (GA_TOP - GA_BASE) / PAGE;
static mut GA_BITS: [u64; GA_PAGES / 64] = [0; GA_PAGES / 64];
static mut GA_ON: bool = false;
static mut GA_STACK_GUARD: usize = 0;

fn ga_on() -> bool {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(GA_ON)) }
}

fn ga_bits() -> &'static mut [u64; GA_PAGES / 64] {
    unsafe { &mut *core::ptr::addr_of_mut!(GA_BITS) }
}

fn ga_set(first: usize, n: usize, used: bool) {
    let b = ga_bits();
    for p in first..(first + n).min(GA_PAGES) {
        if used {
            b[p / 64] |= 1u64 << (p % 64);
        } else {
            b[p / 64] &= !(1u64 << (p % 64));
        }
    }
}

/// Lowest run of `n` free pages in the guarded area.
fn ga_find(n: usize) -> Option<usize> {
    let b = ga_bits();
    let mut run = 0usize;
    let mut p = 0usize;
    while p < GA_PAGES {
        if b[p / 64] & (1u64 << (p % 64)) != 0 {
            run = 0;
        } else {
            run += 1;
            if run == n {
                return Some(p + 1 - n);
            }
        }
        p += 1;
    }
    None
}

/// Program start: the guarded area present and free, reserved in the pool; the
/// main stack's lowest page a guard. Nothing happens when the MMU is off.
fn guards_on(stack_bottom: usize) {
    let on = crate::mmu::set_pages(GA_BASE as u64, (GA_TOP - GA_BASE) as u64, true);
    for w in ga_bits().iter_mut() {
        *w = 0;
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(GA_ON), on) };
    if !on {
        return;
    }
    // reserved in the pool's bitmap (not counted as used memory)
    let b = pool_bits();
    for p in page_of(GA_BASE)..page_of(GA_TOP).min(POOL_PAGES) {
        b[p / 64] |= 1u64 << (p % 64);
    }
    if crate::mmu::set_pages(stack_bottom as u64, PAGE as u64, false) {
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(GA_STACK_GUARD), stack_bottom) };
    }
    if !unsafe { core::ptr::read_volatile(core::ptr::addr_of!(GA_TOLD)) } {
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(GA_TOLD), true) };
        crate::puts("guard pages: program thread stacks guarded (128 MiB guarded area, main stack guard)\n");
    }
}
static mut GA_TOLD: bool = false;

/// Program end: every guarded page present again.
pub fn guards_off() {
    if !ga_on() {
        return;
    }
    crate::mmu::set_pages(GA_BASE as u64, (GA_TOP - GA_BASE) as u64, true);
    let sg = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(GA_STACK_GUARD)) };
    if sg != 0 {
        crate::mmu::set_pages(sg as u64, PAGE as u64, true);
    }
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(GA_STACK_GUARD), 0);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(GA_ON), false);
    }
}

/// `addr` is a guard: an absent page of the guarded area or the main stack's guard.
pub fn is_guard(addr: u64) -> bool {
    ga_on() && crate::mmu::page_valid(addr) == Some(false)
}

/// The part of [a, a + n) inside the guarded area, if any.
fn ga_clip(a: usize, n: usize) -> Option<(usize, usize)> {
    let lo = a.max(GA_BASE);
    let hi = a.saturating_add(n).min(GA_TOP);
    if hi > lo {
        Some((lo, hi))
    } else {
        None
    }
}

/// Anonymous or file-backed, optionally MAP_FIXED. File-backed mappings are
/// copies (read from the image or the overlay). Anonymous PROT_NONE mappings
/// go to the guarded area, where their pages really are absent.
fn sys_mmap(addr: u64, len: u64, prot: u64, flags: u64, fd: u64, off: u64) -> i64 {
    let n = ((len as usize) + 0xFFF) & !0xFFF;
    if n == 0 {
        return -EINVAL;
    }
    let anon = (fd as u32 as i32) < 0;
    if anon && prot == PROT_NONE && flags & MAP_FIXED == 0 && ga_on() {
        if let Some(p) = ga_find(n / PAGE) {
            ga_set(p, n / PAGE, true);
            let base = GA_BASE + p * PAGE;
            crate::mmu::set_pages(base as u64, n as u64, true);
            unsafe { core::ptr::write_bytes(base as *mut u8, 0, n) };
            crate::mmu::set_pages(base as u64, n as u64, false);
            return base as i64;
        }
        // the area is full: an ordinary mapping (present), as before
    }
    // MAP_FIXED over the guarded area: those pages are taken and present while
    // the mapping is filled; PROT_NONE takes them away again afterwards
    let fixed_ga = if flags & MAP_FIXED != 0 && ga_on() { ga_clip(addr as usize, n) } else { None };
    if let Some((lo, hi)) = fixed_ga {
        ga_set((lo - GA_BASE) / PAGE, (hi - lo) / PAGE, true);
        crate::mmu::set_pages(lo as u64, (hi - lo) as u64, true);
    }
    let r = mmap_fill(addr, n, flags, fd, off);
    if let Some((lo, hi)) = fixed_ga {
        if r >= 0 && prot == PROT_NONE {
            crate::mmu::set_pages(lo as u64, (hi - lo) as u64, false);
        }
    }
    r
}

/// mprotect: inside the guarded area PROT_NONE takes pages away and any other
/// protection makes them present (contents kept); elsewhere memory stays as it is.
fn sys_mprotect(addr: u64, len: u64, prot: u64) -> i64 {
    let a = addr as usize;
    if a & 0xFFF != 0 {
        return -EINVAL;
    }
    let n = ((len as usize) + 0xFFF) & !0xFFF;
    if n == 0 || !ga_on() {
        return 0;
    }
    if let Some((lo, hi)) = ga_clip(a, n) {
        crate::mmu::set_pages(lo as u64, (hi - lo) as u64, prot != PROT_NONE);
    }
    0
}

fn mmap_fill(addr: u64, n: usize, flags: u64, fd: u64, off: u64) -> i64 {
    let s = st();
    let base = if flags & MAP_FIXED != 0 {
        let a = addr as usize;
        if a & 0xFFF != 0 || !proc::in_user(a, n) {
            return -EINVAL;
        }
        if a >= proc::BIG_BASE && a + n <= proc::POOL_TOP {
            pool_set(page_of(a), n / PAGE, true);
        }
        a
    } else {
        let floor = page_of(((s.brk + 0x10000 + PAGE - 1) & !(PAGE - 1)).min(proc::POOL_TOP));
        match pool_find(n / PAGE, floor) {
            Some(p) => {
                pool_set(p, n / PAGE, true);
                proc::BIG_BASE + p * PAGE
            }
            None => {
                mem_refused("mmap", n);
                return -ENOMEM;
            }
        }
    };
    let fd32 = fd as u32 as i32;
    if fd32 < 0 {
        unsafe { core::ptr::write_bytes(base as *mut u8, 0, n) };
        return base as i64;
    }
    let f = match get_fd(fd32 as u64) {
        Some(f) => f,
        None => return -EBADF,
    };
    let dst = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, n) };
    // an image file: zeroing, the card read and the cache maintenance (seconds
    // for a model of a hundred megabytes) without the kernel lock; the pages
    // are this call's alone until it returns their address
    if let FdKind::File(e) = f.kind {
        let c = match s.card {
            Some(c) => c,
            None => return -EBADF,
        };
        let held = if n >= LONG_READ { crate::cpu::unlock_all() } else { 0 };
        dst.fill(0);
        let mut ok = true;
        if off < e.size {
            let want = ((e.size - off) as usize).min(n);
            if want >= 4 * 1024 * 1024 {
                crate::puts("    [loading ");
                crate::put_u64((want / (1024 * 1024)) as u64);
                crate::puts(" MB from the image: ");
                crate::puts(h3fs::name_of(&e));
                crate::puts("]\n");
            }
            ok = h3fs::read_range(&c, &e, off, &mut dst[..want]).is_ok();
        }
        proc::sync_icache(base, n);
        crate::cpu::relock(held);
        return if ok { base as i64 } else { -EACCES };
    }
    for b in dst.iter_mut() {
        *b = 0;
    }
    match f.kind {
        FdKind::Rom(d) => {
            let o = off as usize;
            if o < d.len() {
                let k = (d.len() - o).min(n);
                dst[..k].copy_from_slice(&d[o..o + k]);
            }
            base as i64
        }
        FdKind::File(_) => -EBADF, // handled above, without the kernel lock
        FdKind::Mem(id) => {
            if flags & MAP_SHARED != 0 && flags & MAP_FIXED == 0 {
                // a real shared mapping: the file's bytes themselves
                pool_set(page_of(base), n / PAGE, false); // give the pool pages back
                return match ramfs::map_shared(id, off as usize, n) {
                    Some(p) => p as i64,
                    None => -ENOMEM,
                };
            }
            let _ = ramfs::read(id, off as usize, dst);
            proc::sync_icache(base, n);
            base as i64
        }
        _ => -EBADF,
    }
}

/// Pages inside the pool go back to the allocator; anything else is ignored.
/// Guarded-area pages come back present and free.
fn sys_munmap(addr: u64, len: u64) -> i64 {
    let a = addr as usize;
    let n = ((len as usize) + 0xFFF) & !0xFFF;
    if a & 0xFFF != 0 || n == 0 {
        return -EINVAL;
    }
    if ga_on() {
        if let Some((lo, hi)) = ga_clip(a, n) {
            crate::mmu::set_pages(lo as u64, (hi - lo) as u64, true);
            ga_set((lo - GA_BASE) / PAGE, (hi - lo) / PAGE, false);
        }
    }
    if a >= proc::BIG_BASE && a < proc::POOL_TOP {
        // the guarded area stays reserved in the pool
        let pool_end = if ga_on() { GA_BASE } else { proc::POOL_TOP };
        let end = (a + n).min(pool_end);
        let heap_top = st().brk;
        // never free the program image or the live heap
        let start = a.max((heap_top + PAGE - 1) & !(PAGE - 1));
        if end > start {
            pool_set(page_of(start), (end - start) / PAGE, false);
        }
    }
    0
}

// ------------------------------------------------------------- misc
/// Wall time base: the board's clock chip (or `date set`) when known, else
/// the build date (rtc.rs).
fn wall_base() -> u64 {
    let w = crate::rtc::wall_offset();
    if w != 0 {
        w
    } else {
        crate::rtc::build_epoch()
    }
}

/// CLOCK_REALTIME (0), REALTIME_COARSE (5) and REALTIME_ALARM (8) carry wall
/// time (wall_base + uptime); every monotonic clock is uptime.
fn is_realtime(clockid: u64) -> bool {
    clockid == 0 || clockid == 5 || clockid == 8
}

fn sys_clock_gettime(clockid: u64, ptr: u64) -> i64 {
    let buf = match user_slice_mut(ptr, 16) {
        Some(b) => b,
        None => return -EINVAL,
    };
    let f = time::cntfrq().max(1);
    let p = time::cntpct();
    let secs = p / f + if is_realtime(clockid) { wall_base() } else { 0 };
    buf[..8].copy_from_slice(&secs.to_le_bytes());
    buf[8..].copy_from_slice(&((p % f) * 1_000_000_000 / f).to_le_bytes());
    0
}

fn sleep_ms(ms: u64) {
    if ms == 0 {
        sched::yield_now();
        return;
    }
    sched::sleep_ms(ms);
}

fn sys_nanosleep(ptr: u64) -> i64 {
    match ts_ms(ptr) {
        Some(ms) => {
            sleep_ms(ms);
            0
        }
        None => -EINVAL,
    }
}

fn sys_clock_nanosleep(clockid: u64, flags: u64, ptr: u64) -> i64 {
    let ms = match ts_ms(ptr) {
        Some(ms) => ms,
        None => return -EINVAL,
    };
    if flags & 1 != 0 {
        // TIMER_ABSTIME: against uptime, or against the build epoch for CLOCK_REALTIME
        let mut now = time::cntpct() * 1000 / time::cntfrq().max(1);
        if is_realtime(clockid) {
            now += wall_base() * 1000;
        }
        sleep_ms(ms.saturating_sub(now));
    } else {
        sleep_ms(ms);
    }
    0
}

fn put_field(buf: &mut [u8], i: usize, s: &str) {
    let dst = &mut buf[i * 65..(i + 1) * 65];
    for b in dst.iter_mut() {
        *b = 0;
    }
    let n = s.len().min(64);
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
}

fn sys_uname(ptr: u64) -> i64 {
    let buf = match user_slice_mut(ptr, 6 * 65) {
        Some(b) => b,
        None => return -EINVAL,
    };
    put_field(buf, 0, "HOM3OS");
    put_field(buf, 1, "deck");
    put_field(buf, 2, env!("HOM3OS_BUILD_DATE"));
    put_field(buf, 3, "native");
    put_field(buf, 4, "aarch64");
    put_field(buf, 5, "hom3");
    0
}

fn sys_getrandom(ptr: u64, len: u64, flags: u64) -> i64 {
    // "whatever there is, it is for no key" (what a hash table starts from)
    const GRND_INSECURE: u64 = 4;
    let buf = match user_slice_mut(ptr, len) {
        Some(b) => b,
        None => return -EINVAL,
    };
    if flags & GRND_INSECURE != 0 {
        fill_random(buf);
        return len as i64;
    }
    random_for_program(buf)
}

fn sys_sysinfo(ptr: u64) -> i64 {
    let buf = match user_slice_mut(ptr, 112) {
        Some(b) => b,
        None => return -EINVAL,
    };
    for b in buf.iter_mut() {
        *b = 0;
    }
    buf[0..8].copy_from_slice(&(time::cntpct() / time::cntfrq().max(1)).to_le_bytes());
    let total = (proc::POOL_TOP - proc::BIG_BASE) as u64;
    buf[32..40].copy_from_slice(&total.to_le_bytes());
    buf[40..48].copy_from_slice(&(total / 2).to_le_bytes());
    buf[104..108].copy_from_slice(&1u32.to_le_bytes());
    0
}

fn sys_prlimit64(old: u64) -> i64 {
    if old != 0 {
        if let Some(b) = user_slice_mut(old, 16) {
            b[..8].copy_from_slice(&u64::MAX.to_le_bytes());
            b[8..].copy_from_slice(&u64::MAX.to_le_bytes());
        }
    }
    0
}

fn log_unknown(nr: u64) {
    let s = st();
    for slot in s.unknown_logged.iter_mut() {
        if *slot == nr {
            return;
        }
        if *slot == 0 {
            *slot = nr;
            break;
        }
    }
    crate::puts("[syscall] unsupported nr ");
    crate::put_u64(nr);
    crate::puts(" -> ENOSYS\n");
}

// ------------------------------------------------------------- threads
fn sys_clone(flags: u64, stack: u64, ptid: u64, tls: u64, ctid: u64, pc: u64) -> i64 {
    if flags & CLONE_VM == 0 {
        return -ENOSYS; // fork: no second address space
    }
    if stack == 0 || !proc::in_user(stack as usize, 16) {
        return -EINVAL;
    }
    let slot = match sched::spawn_user(pc, stack, if flags & CLONE_SETTLS != 0 { tls } else { 0 }, 1) {
        Some(s) => s,
        None => return -EAGAIN,
    };
    let tid = sched::tid_of(slot);
    if flags & CLONE_PARENT_SETTID != 0 && ptid != 0 {
        wr_u32(ptid, tid as u32);
    }
    if flags & CLONE_CHILD_SETTID != 0 && ctid != 0 {
        wr_u32(ctid, tid as u32);
    }
    if flags & CLONE_CHILD_CLEARTID != 0 && ctid != 0 {
        sched::set_clear_tid(slot, ctid);
    }
    tid as i64
}

fn thread_exit_current() -> ! {
    let c = sched::current();
    let addr = sched::clear_tid(c);
    if addr != 0 {
        wr_u32(addr, 0);
        sched::wake(addr, 1);
    }
    sched::exit_user_thread()
}

// membarrier(2): the commands musl's dynamic linker uses, and the query.
pub const MEMBARRIER_CMD_QUERY: u64 = 0;
pub const MEMBARRIER_CMD_PRIVATE_EXPEDITED: u64 = 1 << 3;
pub const MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED: u64 = 1 << 4;

/// What membarrier answers: the two private-expedited commands
/// succeed (Ok(true): the barrier is to be carried out; Ok(false): nothing
/// to do), the query names them, anything else is refused as Linux refuses
/// an unknown command. Never ENOSYS: on ENOSYS musl falls back to signalling
/// every thread and waiting for answers HOM3OS's threads cannot give.
pub fn membarrier_answer(cmd: u64, flags: u64) -> Result<(i64, bool), i64> {
    if flags != 0 {
        return Err(-EINVAL);
    }
    match cmd {
        MEMBARRIER_CMD_QUERY => Ok(((MEMBARRIER_CMD_PRIVATE_EXPEDITED | MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED) as i64, false)),
        MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED => Ok((0, false)),
        MEMBARRIER_CMD_PRIVATE_EXPEDITED => Ok((0, true)),
        _ => Err(-EINVAL),
    }
}

fn sys_membarrier(cmd: u64, flags: u64) -> i64 {
    match membarrier_answer(cmd, flags) {
        Ok((r, barrier)) => {
            if barrier {
                crate::sched::barrier_all();
            }
            r
        }
        Err(e) => e,
    }
}

fn sys_futex(uaddr: u64, op: u64, val: u64, timeout: u64, uaddr2: u64, val3: u64) -> i64 {
    if uaddr == 0 || !proc::in_user(uaddr as usize, 4) {
        return -EINVAL;
    }
    match op & 0x7F {
        0 | 9 => {
            // WAIT / WAIT_BITSET (bitset ignored)
            let ms = if op & 0x7F == 9 && timeout != 0 {
                // absolute: uptime, or the build epoch when FUTEX_CLOCK_REALTIME is set
                let mut now = time::cntpct() * 1000 / time::cntfrq().max(1);
                if op & 256 != 0 {
                    now += wall_base() * 1000;
                }
                ts_ms(timeout).map(|t| t.saturating_sub(now))
            } else {
                ts_ms(timeout)
            };
            match sched::block_futex(uaddr, val as u32, ms) {
                1 => -EAGAIN,
                0 => 0,
                _ => -ETIMEDOUT,
            }
        }
        1 | 10 => sched::wake(uaddr, val as usize) as i64,
        3 => sched::requeue(uaddr, uaddr2, val as usize, timeout as usize) as i64,
        4 => {
            match rd_u32(uaddr) {
                Some(v) if v as u64 == (val3 & 0xFFFF_FFFF) => {}
                _ => return -EAGAIN,
            }
            sched::requeue(uaddr, uaddr2, val as usize, timeout as usize) as i64
        }
        _ => -ENOSYS,
    }
}

// ------------------------------------------------------------- sockets
fn sock_of(fd: u64) -> Result<(usize, Fd), i64> {
    match get_fd(fd) {
        Some(f) => match f.kind {
            FdKind::Sock(id) => Ok((id, f)),
            _ => Err(-ENOTSOCK),
        },
        None => Err(-EBADF),
    }
}

/// Port from a sockaddr: inet/inet6 take the big-endian field, unix sockets
/// hash their path.
fn port_of_addr(addr: u64, len: u64) -> Option<u16> {
    let b = user_slice(addr, len.max(2).min(128))?;
    let fam = u16::from_le_bytes([b[0], b[1]]);
    match fam {
        2 | 10 => {
            if b.len() < 4 {
                return None;
            }
            Some(u16::from_be_bytes([b[2], b[3]]))
        }
        1 => {
            let mut end = 2;
            while end < b.len() && b[end] != 0 {
                end += 1;
            }
            Some(net::unix_port(&b[2..end]))
        }
        _ => None,
    }
}

/// sockaddr_in for 127.0.0.1:port (or sockaddr_un with an empty path).
fn put_sockaddr(addr: u64, lenp: u64, family: u16, port: u16) {
    if addr == 0 {
        return;
    }
    let cap = rd_u32(lenp).unwrap_or(16) as u64;
    if family == 1 {
        if let Some(b) = user_slice_mut(addr, cap.min(2)) {
            if b.len() >= 2 {
                b[..2].copy_from_slice(&1u16.to_le_bytes());
            }
        }
        wr_u32(lenp, 2);
        return;
    }
    if let Some(b) = user_slice_mut(addr, cap.min(16)) {
        for x in b.iter_mut() {
            *x = 0;
        }
        if b.len() >= 8 {
            b[..2].copy_from_slice(&2u16.to_le_bytes());
            b[2..4].copy_from_slice(&port.to_be_bytes());
            b[4] = 127;
            b[5] = 0;
            b[6] = 0;
            b[7] = 1;
        }
    }
    wr_u32(lenp, 16);
}

fn sys_socket(domain: u64, stype: u64) -> i64 {
    let fam = match domain {
        1 => 1u16,
        2 | 10 => 2u16,
        _ => return -EAFNOSUPPORT,
    };
    if stype & 0xFF != 1 {
        return -EPROTONOSUPPORT; // stream only
    }
    let id = match net::sock_new(fam) {
        Some(id) => id,
        None => return -EMFILE,
    };
    let mut f = fd_of(FdKind::Sock(id));
    f.nonblock = stype & 0x800 != 0;
    let r = alloc_fd(f);
    if r < 0 {
        net::close(id);
    }
    r
}

fn sys_socketpair(domain: u64, stype: u64, sv: u64) -> i64 {
    let fam = match domain {
        1 => 1u16,
        2 | 10 => 2u16,
        _ => return -EAFNOSUPPORT,
    };
    if stype & 0xFF != 1 {
        return -EPROTONOSUPPORT;
    }
    let (a, b) = match net::pair(fam) {
        Some(p) => p,
        None => return -EMFILE,
    };
    let mut fa = fd_of(FdKind::Sock(a));
    let mut fb = fd_of(FdKind::Sock(b));
    fa.nonblock = stype & 0x800 != 0;
    fb.nonblock = fa.nonblock;
    let ra = alloc_fd(fa);
    if ra < 0 {
        net::close(a);
        net::close(b);
        return ra;
    }
    let rb = alloc_fd(fb);
    if rb < 0 {
        let _ = sys_close(ra as u64);
        net::close(b);
        return rb;
    }
    if !wr_u32(sv, ra as u32) || !wr_u32(sv + 4, rb as u32) {
        return -EINVAL;
    }
    0
}

fn sys_bind(fd: u64, addr: u64, len: u64) -> i64 {
    let (id, _) = match sock_of(fd) {
        Ok(v) => v,
        Err(e) => return e,
    };
    match port_of_addr(addr, len) {
        Some(p) => net::bind(id, p),
        None => -EINVAL,
    }
}

fn sys_listen(fd: u64) -> i64 {
    match sock_of(fd) {
        Ok((id, _)) => net::listen(id),
        Err(e) => e,
    }
}

fn sys_accept4(fd: u64, addr: u64, lenp: u64, flags: u64) -> i64 {
    let (id, f) = match sock_of(fd) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let r = net::accept(id, f.nonblock);
    if r < 0 {
        return r;
    }
    let peer = r as usize;
    let mut nf = fd_of(FdKind::Sock(peer));
    nf.nonblock = flags & 0x800 != 0;
    let nfd = alloc_fd(nf);
    if nfd < 0 {
        net::close(peer);
        return nfd;
    }
    if let Some(s) = net::sock(peer) {
        put_sockaddr(addr, lenp, s.family, s.peer_port);
    }
    nfd
}

fn sys_connect(fd: u64, addr: u64, len: u64) -> i64 {
    let (id, _) = match sock_of(fd) {
        Ok(v) => v,
        Err(e) => return e,
    };
    match port_of_addr(addr, len) {
        Some(p) => net::connect(id, p),
        None => -EINVAL,
    }
}

fn sys_getsockname(fd: u64, addr: u64, lenp: u64, peer: bool) -> i64 {
    let (id, _) = match sock_of(fd) {
        Ok(v) => v,
        Err(e) => return e,
    };
    match net::sock(id) {
        Some(s) => {
            put_sockaddr(addr, lenp, s.family, if peer { s.peer_port } else { s.port });
            0
        }
        None => -EBADF,
    }
}

fn sys_sendto(fd: u64, ptr: u64, len: u64, flags: u64) -> i64 {
    let (id, f) = match sock_of(fd) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let buf = match user_slice(ptr, len) {
        Some(b) => b,
        None => return -EINVAL,
    };
    net::send(id, buf, f.nonblock || flags & MSG_DONTWAIT != 0)
}

fn sys_recvfrom(fd: u64, ptr: u64, len: u64, flags: u64, addr: u64, lenp: u64) -> i64 {
    let (id, mut f) = match sock_of(fd) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let buf = match user_slice_mut(ptr, len) {
        Some(b) => b,
        None => return -EINVAL,
    };
    let r = read_into(&mut f, buf, None, flags & MSG_DONTWAIT != 0, flags & MSG_PEEK != 0);
    if addr != 0 {
        if let Some(s) = net::sock(id) {
            put_sockaddr(addr, lenp, s.family, s.peer_port);
        }
    }
    r
}

/// struct msghdr (arm64): name @0, namelen @8, iov @16, iovlen @24, control @32, controllen @40, flags @48.
fn sys_sendmsg(fd: u64, msg: u64, flags: u64) -> i64 {
    let (id, f) = match sock_of(fd) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let iovp = match rd_u64(msg + 16) {
        Some(v) => v,
        None => return -EINVAL,
    };
    let cnt = rd_u64(msg + 24).unwrap_or(0);
    let nb = f.nonblock || flags & MSG_DONTWAIT != 0;
    let mut total: i64 = 0;
    for i in 0..cnt.min(64) {
        let (base, len) = match iov(iovp, i) {
            Some(v) => v,
            None => return -EINVAL,
        };
        if len == 0 {
            continue;
        }
        let buf = match user_slice(base, len) {
            Some(b) => b,
            None => return -EINVAL,
        };
        let r = net::send(id, buf, nb);
        if r < 0 {
            return if total > 0 { total } else { r };
        }
        total += r;
        if (r as u64) < len {
            break;
        }
    }
    total
}

fn sys_recvmsg(fd: u64, msg: u64, flags: u64) -> i64 {
    let (_, mut f) = match sock_of(fd) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let iovp = match rd_u64(msg + 16) {
        Some(v) => v,
        None => return -EINVAL,
    };
    let cnt = rd_u64(msg + 24).unwrap_or(0);
    let mut total: i64 = 0;
    for i in 0..cnt.min(64) {
        let (base, len) = match iov(iovp, i) {
            Some(v) => v,
            None => return -EINVAL,
        };
        if len == 0 {
            continue;
        }
        let buf = match user_slice_mut(base, len) {
            Some(b) => b,
            None => return -EINVAL,
        };
        let r = read_into(&mut f, buf, None, flags & MSG_DONTWAIT != 0, flags & MSG_PEEK != 0);
        if r < 0 {
            return if total > 0 { total } else { r };
        }
        total += r;
        if (r as u64) < len {
            break;
        }
    }
    wr_u64(msg + 40, 0); // no control data
    wr_u32(msg + 48, 0);
    total
}

fn sys_getsockopt(fd: u64, level: u64, name: u64, val: u64, lenp: u64) -> i64 {
    let (id, _) = match sock_of(fd) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let v: u32 = if level == 1 {
        match name {
            3 => 1, // SO_TYPE: stream
            4 => 0, // SO_ERROR
            30 => match net::sock(id) {
                Some(s) if s.state == net::SState::Listening => 1,
                _ => 0,
            },
            7 | 8 => net::CHAN_BYTES as u32, // SO_SNDBUF / SO_RCVBUF
            _ => 0,
        }
    } else {
        0
    };
    let cap = rd_u32(lenp).unwrap_or(0);
    if cap >= 4 {
        wr_u32(val, v);
        wr_u32(lenp, 4);
    }
    0
}

fn sys_shutdown(fd: u64, how: u64) -> i64 {
    match sock_of(fd) {
        Ok((id, _)) => net::shutdown(id, how),
        Err(e) => e,
    }
}

fn sys_pipe2(fds: u64, flags: u64) -> i64 {
    let ch = match net::chan_new() {
        Some(c) => c,
        None => return -EMFILE,
    };
    let mut r = fd_of(FdKind::PipeR(ch));
    let mut w = fd_of(FdKind::PipeW(ch));
    r.nonblock = flags & O_NONBLOCK != 0;
    w.nonblock = r.nonblock;
    let a = alloc_fd(r);
    if a < 0 {
        net::chan_close_read(ch);
        net::chan_close_write(ch);
        return a;
    }
    let b = alloc_fd(w);
    if b < 0 {
        let _ = sys_close(a as u64);
        net::chan_close_write(ch);
        return b;
    }
    if !wr_u32(fds, a as u32) || !wr_u32(fds + 4, b as u32) {
        return -EINVAL;
    }
    0
}

fn sys_eventfd2(initval: u64, flags: u64) -> i64 {
    let ch = match net::chan_new() {
        Some(c) => c,
        None => return -EMFILE,
    };
    if initval != 0 {
        net::chan_put(ch, &initval.to_le_bytes());
    }
    let mut f = fd_of(FdKind::Event(ch));
    f.nonblock = flags & O_NONBLOCK != 0;
    let r = alloc_fd(f);
    if r < 0 {
        net::chan_close_read(ch);
        net::chan_close_write(ch);
    }
    r
}

// ------------------------------------------------------------- epoll / poll
/// (readable, writable, hangup) of a descriptor.
fn readiness(fd: u64) -> Option<(bool, bool, bool)> {
    let f = get_fd(fd)?;
    Some(match f.kind {
        FdKind::Sock(id) => net::sock_ready(id),
        FdKind::PipeR(ch) => net::chan_ready(ch, false),
        FdKind::PipeW(ch) => net::chan_ready(ch, true),
        FdKind::Event(ch) => (net::chan_count(ch) >= 8, net::chan_space(ch) >= 8, false),
        FdKind::Epoll(_) => (false, false, false),
        FdKind::Console => (false, true, false),
        FdKind::Screen | FdKind::Rga => (false, true, false),
        // readable: the monitor changed since the holder last asked (SCREEN_INFO)
        FdKind::Hdmi => (crate::hdmiout::changed(), true, false),
        FdKind::Vsync(v) => (crate::screen::vsync_ready(v), false, false),
        FdKind::Evdev => (crate::screen::touch_pending(), false, false),
        FdKind::Pointer => (crate::pointer::pending(), false, false),
        FdKind::Radio => (crate::serial::pending() > 0 || !crate::serial::present(), true, false),
        FdKind::Mesh => (crate::mesh::pending(), true, false),
        _ => (true, true, false),
    })
}

fn sys_epoll_create1() -> i64 {
    match net::epoll_new() {
        Some(id) => alloc_fd(fd_of(FdKind::Epoll(id))),
        None => -EMFILE,
    }
}

fn epoll_id(fd: u64) -> Result<usize, i64> {
    match get_fd(fd) {
        Some(f) => match f.kind {
            FdKind::Epoll(id) => Ok(id),
            _ => Err(-EINVAL),
        },
        None => Err(-EBADF),
    }
}

fn sys_epoll_ctl(epfd: u64, op: u64, fd: u64, ev: u64) -> i64 {
    let id = match epoll_id(epfd) {
        Ok(i) => i,
        Err(e) => return e,
    };
    if get_fd(fd).is_none() {
        return -EBADF;
    }
    let (events, data) = if op == 2 {
        (0, 0)
    } else {
        match (rd_u32(ev), rd_u64(ev + 8)) {
            (Some(e), Some(d)) => (e, d),
            _ => return -EINVAL,
        }
    };
    net::epoll_ctl(id, op, fd as i32, events, data)
}

fn sys_epoll_pwait(epfd: u64, evp: u64, maxevents: u64, timeout: u64) -> i64 {
    let id = match epoll_id(epfd) {
        Ok(i) => i,
        Err(e) => return e,
    };
    let max = (maxevents as usize).max(1).min(64);
    let out = match user_slice_mut(evp, (max * 16) as u64) {
        Some(b) => b,
        None => return -EINVAL,
    };
    let tmo = timeout as u32 as i32;
    let deadline = if tmo < 0 { u64::MAX } else { time::uptime_ms_raw() + tmo as u64 };
    loop {
        let mut n = 0usize;
        let items = net::epolls()[id].n;
        for k in 0..items {
            if n >= max {
                break;
            }
            let it = net::epolls()[id].items[k];
            let (r, w, hup) = match readiness(it.fd as u64) {
                Some(v) => v,
                None => (false, false, true),
            };
            let mut ev = 0u32;
            if r && it.events & (EPOLLIN | EPOLLRDNORM) != 0 {
                ev |= it.events & (EPOLLIN | EPOLLRDNORM);
            }
            if w && it.events & EPOLLOUT != 0 {
                ev |= EPOLLOUT;
            }
            if hup {
                ev |= EPOLLHUP;
            }
            if ev != 0 {
                let rec = &mut out[n * 16..(n + 1) * 16];
                rec[0..4].copy_from_slice(&ev.to_le_bytes());
                rec[4..8].copy_from_slice(&0u32.to_le_bytes());
                rec[8..16].copy_from_slice(&it.data.to_le_bytes());
                n += 1;
            }
        }
        if n > 0 {
            return n as i64;
        }
        if proc::exiting() {
            return 0;
        }
        let now = time::uptime_ms_raw();
        if now >= deadline {
            return 0;
        }
        let wait = if deadline == u64::MAX { None } else { Some(deadline - now) };
        let _ = sched::block(net::io_chan(), wait);
    }
}

/// sched_setaffinity: the mask is kept per thread (threads it creates inherit
/// it) and honoured once the other cores run (SMP). CPU numbers as Linux on
/// the RK3588: 0-3 the A55s, 4-7 the A76s.
fn sys_sched_setaffinity(me: usize, pid: u64, len: u64, maskp: u64) -> i64 {
    if len == 0 {
        return -EINVAL;
    }
    let b = match user_slice(maskp, len.min(8)) {
        Some(b) => b,
        None => return -EFAULT,
    };
    let mut m = [0u8; 8];
    m[..b.len()].copy_from_slice(b);
    let mask = u64::from_le_bytes(m) & sched::CPU_MASK_ALL;
    if mask == 0 {
        return -EINVAL;
    }
    let slot = if pid == 0 {
        me
    } else {
        match sched::slot_of_tid(pid) {
            Some(s) => s,
            None => return -ESRCH,
        }
    };
    sched::set_affinity(slot, mask);
    0
}

/// sched_getaffinity: the thread's mask limited to the CPUs that run now
/// (musl's sysconf counts these for "online processors").
fn sys_sched_getaffinity(me: usize, pid: u64, len: u64, maskp: u64) -> i64 {
    if len < 8 {
        return -EINVAL;
    }
    let slot = if pid == 0 {
        me
    } else {
        match sched::slot_of_tid(pid) {
            Some(s) => s,
            None => return -ESRCH,
        }
    };
    let mut mask = sched::affinity(slot) & sched::online_cpus();
    if mask == 0 {
        mask = sched::online_cpus();
    }
    match user_slice_mut(maskp, 8) {
        Some(out) => out.copy_from_slice(&mask.to_le_bytes()),
        None => return -EFAULT,
    }
    8
}

fn sys_ppoll(fdsp: u64, nfds: u64, tsp: u64) -> i64 {
    let n = (nfds as usize).min(64);
    let fds = match user_slice_mut(fdsp, (n * 8) as u64) {
        Some(b) => b,
        None => return -EINVAL,
    };
    let deadline = match ts_ms(tsp) {
        Some(ms) => time::uptime_ms_raw() + ms,
        None => u64::MAX,
    };
    loop {
        let mut count = 0i64;
        for k in 0..n {
            let rec = &mut fds[k * 8..(k + 1) * 8];
            let fd = i32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]);
            let events = u16::from_le_bytes([rec[4], rec[5]]);
            let mut rev = 0u16;
            if fd >= 0 {
                match readiness(fd as u64) {
                    Some((r, w, hup)) => {
                        if r && events & 0x41 != 0 {
                            rev |= events & 0x41; // POLLIN | POLLRDNORM
                        }
                        if w && events & 0x104 != 0 {
                            rev |= events & 0x104; // POLLOUT | POLLWRNORM
                        }
                        if hup {
                            rev |= 0x10;
                        }
                    }
                    None => rev = 0x20, // POLLNVAL
                }
            }
            rec[6..8].copy_from_slice(&rev.to_le_bytes());
            if rev != 0 {
                count += 1;
            }
        }
        if count > 0 {
            return count;
        }
        if proc::exiting() {
            return 0;
        }
        let now = time::uptime_ms_raw();
        if now >= deadline {
            return 0;
        }
        let wait = if deadline == u64::MAX { None } else { Some(deadline - now) };
        let _ = sched::block(net::io_chan(), wait);
    }
}

/// prctl: thread names and the few process flags runtimes set when they start.
fn sys_prctl(option: u64, arg2: u64) -> i64 {
    match option {
        // PR_SET_PDEATHSIG, PR_SET_DUMPABLE, PR_SET_NAME, PR_SET_NO_NEW_PRIVS, PR_SET_VMA
        1 | 4 | 15 | 38 | 0x5356_4d41 => 0,
        // PR_GET_PDEATHSIG: no signal set
        2 => match user_slice_mut(arg2, 4) {
            Some(b) => {
                b.copy_from_slice(&0i32.to_le_bytes());
                0
            }
            None => -EFAULT,
        },
        // PR_GET_DUMPABLE
        3 => 1,
        // PR_GET_NAME: 16 bytes, NUL-terminated
        16 => match user_slice_mut(arg2, 16) {
            Some(b) => {
                b.fill(0);
                b[..4].copy_from_slice(b"hom3");
                0
            }
            None => -EFAULT,
        },
        _ => -EINVAL,
    }
}

/// select(): fd_set bitmaps (1024 bits each); blocks on the IO channel like
/// epoll/poll. `tsp` = timespec or null.
fn sys_pselect6(nfds: u64, rp: u64, wp: u64, ep: u64, tsp: u64) -> i64 {
    let n = (nfds as usize).min(1024);
    let mut sets = [[0u8; 128]; 3];
    let ptrs = [rp, wp, ep];
    for k in 0..3 {
        if ptrs[k] != 0 {
            match user_slice(ptrs[k], 128) {
                Some(b) => sets[k].copy_from_slice(b),
                None => return -EINVAL,
            }
        }
    }
    let deadline = match ts_ms(tsp) {
        Some(ms) => time::uptime_ms_raw() + ms,
        None => u64::MAX,
    };
    loop {
        let mut out = [[0u8; 128]; 3];
        let mut count = 0i64;
        for fd in 0..n {
            let (byte, bit) = (fd / 8, 1u8 << (fd % 8));
            let want_r = sets[0][byte] & bit != 0;
            let want_w = sets[1][byte] & bit != 0;
            let want_e = sets[2][byte] & bit != 0;
            if !(want_r || want_w || want_e) {
                continue;
            }
            match readiness(fd as u64) {
                Some((r, w, hup)) => {
                    if want_r && (r || hup) {
                        out[0][byte] |= bit;
                        count += 1;
                    }
                    if want_w && w {
                        out[1][byte] |= bit;
                        count += 1;
                    }
                }
                None => return -EBADF,
            }
        }
        let now = time::uptime_ms_raw();
        if count > 0 || now >= deadline || proc::exiting() {
            for k in 0..3 {
                if ptrs[k] != 0 {
                    if let Some(b) = user_slice_mut(ptrs[k], 128) {
                        b.copy_from_slice(&out[k]);
                    }
                }
            }
            return count;
        }
        let wait = if deadline == u64::MAX { None } else { Some(deadline - now) };
        let _ = sched::block(net::io_chan(), wait);
    }
}

fn sys_getrusage(ptr: u64) -> i64 {
    if let Some(b) = user_slice_mut(ptr, 144) {
        for x in b.iter_mut() {
            *x = 0;
        }
    }
    0
}

// ------------------------------------------------------------- dispatch
/// Dispatch. `frame.x[8]` = number, `x[0..6]` = arguments; result in x[0].
pub fn handle(frame: *mut Frame) -> *mut Frame {
    let f = unsafe { &mut *frame };
    let nr = f.x[8];
    let a = [f.x[0], f.x[1], f.x[2], f.x[3], f.x[4], f.x[5]];
    let me = sched::current();
    // a process exit was requested (another thread, `kill`, a fault)
    if proc::exiting() {
        if me == sched::proc_main() {
            f.x[0] = proc::exit_code() as u64;
            f.elr = proc::exit_trampoline_addr();
            return frame;
        }
        if sched::is_user(me) {
            thread_exit_current();
        }
    }
    sched::note_sys(nr as u16, a[0]);
    let r: i64 = match nr {
        SYS_WRITE => sys_write(a[0], a[1], a[2], None),
        SYS_WRITEV => sys_writev(a[0], a[1], a[2]),
        SYS_PWRITE64 => sys_write(a[0], a[1], a[2], Some(a[3])),
        SYS_READ => sys_read(a[0], a[1], a[2], None),
        SYS_READV => sys_readv(a[0], a[1], a[2]),
        SYS_PREAD64 => sys_read(a[0], a[1], a[2], Some(a[3])),
        SYS_OPENAT => sys_openat(a[0], a[1], a[2]),
        SYS_CLOSE => sys_close(a[0]),
        SYS_LSEEK => sys_lseek(a[0], a[1], a[2]),
        SYS_FSTAT => sys_fstat(a[0], a[1]),
        SYS_NEWFSTATAT => sys_newfstatat(a[0], a[1], a[2], a[3]),
        SYS_FACCESSAT | SYS_FACCESSAT2 => sys_faccessat(a[0], a[1]),
        SYS_READLINKAT => sys_readlinkat(a[0], a[1], a[2], a[3]),
        SYS_GETDENTS64 => sys_getdents64(a[0], a[1], a[2]),
        SYS_MKDIRAT => sys_mkdirat(a[0], a[1]),
        SYS_UNLINKAT => sys_unlinkat(a[0], a[1], a[2]),
        SYS_RENAMEAT => sys_renameat(a[0], a[1], a[2], a[3]),
        SYS_RENAMEAT2 => sys_renameat(a[0], a[1], a[2], a[3]),
        SYS_TRUNCATE => sys_truncate(a[0], a[1]),
        SYS_FTRUNCATE => sys_ftruncate(a[0], a[1]),
        SYS_FALLOCATE => sys_ftruncate(a[0], a[2] + a[3]),
        SYS_SYMLINKAT | SYS_LINKAT => -EROFS,
        SYS_CHDIR => sys_chdir(a[0]),
        SYS_FCHDIR => sys_fchdir(a[0]),
        SYS_GETCWD => sys_getcwd(a[0], a[1]),
        SYS_SYNC | SYS_FSYNC | SYS_FDATASYNC | SYS_FLOCK | SYS_FCHMOD | SYS_FCHMODAT | SYS_FCHOWN | SYS_FCHOWNAT | SYS_UTIMENSAT => 0,
        SYS_DUP => sys_dup(a[0]),
        SYS_DUP3 => sys_dup3(a[0], a[1]),
        SYS_FCNTL => sys_fcntl(a[0], a[1], a[2]),
        SYS_IOCTL => sys_ioctl(a[0], a[1], a[2]),
        SYS_PIPE2 => sys_pipe2(a[0], a[1]),
        SYS_EVENTFD2 => sys_eventfd2(a[0], a[1]),
        SYS_EPOLL_CREATE1 => sys_epoll_create1(),
        SYS_EPOLL_CTL => sys_epoll_ctl(a[0], a[1], a[2], a[3]),
        SYS_EPOLL_PWAIT => sys_epoll_pwait(a[0], a[1], a[2], a[3]),
        SYS_PPOLL => sys_ppoll(a[0], a[1], a[2]),
        SYS_PRCTL => sys_prctl(a[0], a[1]),
        SYS_PSELECT6 => sys_pselect6(a[0], a[1], a[2], a[3], a[4]),
        SYS_MEMBARRIER => sys_membarrier(a[0], a[1]),
        SYS_STATX | SYS_MREMAP | SYS_EXECVE | SYS_RSEQ | SYS_RT_SIGTIMEDWAIT | SYS_MBIND | SYS_SENDFILE | SYS_PIDFD_OPEN => -ENOSYS,
        SYS_SOCKET => sys_socket(a[0], a[1]),
        SYS_SOCKETPAIR => sys_socketpair(a[0], a[1], a[3]),
        SYS_BIND => sys_bind(a[0], a[1], a[2]),
        SYS_LISTEN => sys_listen(a[0]),
        SYS_ACCEPT => sys_accept4(a[0], a[1], a[2], 0),
        SYS_ACCEPT4 => sys_accept4(a[0], a[1], a[2], a[3]),
        SYS_CONNECT => sys_connect(a[0], a[1], a[2]),
        SYS_GETSOCKNAME => sys_getsockname(a[0], a[1], a[2], false),
        SYS_GETPEERNAME => sys_getsockname(a[0], a[1], a[2], true),
        SYS_SENDTO => sys_sendto(a[0], a[1], a[2], a[3]),
        SYS_RECVFROM => sys_recvfrom(a[0], a[1], a[2], a[3], a[4], a[5]),
        SYS_SENDMSG => sys_sendmsg(a[0], a[1], a[2]),
        SYS_RECVMSG => sys_recvmsg(a[0], a[1], a[2]),
        SYS_SETSOCKOPT => match sock_of(a[0]) {
            Ok(_) => 0,
            Err(e) => e,
        },
        SYS_GETSOCKOPT => sys_getsockopt(a[0], a[1], a[2], a[3], a[4]),
        SYS_SHUTDOWN => sys_shutdown(a[0], a[1]),
        SYS_UMASK => 0o22,
        SYS_SYSINFO => sys_sysinfo(a[0]),
        SYS_SET_ROBUST_LIST | SYS_GET_ROBUST_LIST => 0,
        SYS_CLOCK_GETRES => match user_slice_mut(a[1], 16) {
            Some(b) => {
                b[..8].copy_from_slice(&0u64.to_le_bytes());
                b[8..].copy_from_slice(&1000u64.to_le_bytes());
                0
            }
            None => 0,
        },
        SYS_EXIT => {
            if me == sched::proc_main() || !sched::is_user(me) {
                f.x[0] = a[0];
                f.elr = proc::exit_trampoline_addr();
                return frame;
            }
            thread_exit_current();
        }
        SYS_EXIT_GROUP => {
            if me == sched::proc_main() || !sched::is_user(me) {
                f.x[0] = a[0];
                f.elr = proc::exit_trampoline_addr();
                return frame;
            }
            proc::request_exit(a[0] as i64);
            thread_exit_current();
        }
        SYS_KILL => {
            let pid = a[0] as i64;
            let sig = a[1];
            if (pid == 1 || pid == 0 || pid == -1) && sig != 0 {
                proc::request_exit(128 + sig as i64);
            }
            0
        }
        SYS_TKILL | SYS_TGKILL => 0,
        SYS_BRK => sys_brk(a[0]),
        SYS_MMAP => sys_mmap(a[0], a[1], a[2], a[3], a[4], a[5]),
        SYS_MUNMAP => sys_munmap(a[0], a[1]),
        SYS_MPROTECT => sys_mprotect(a[0], a[1], a[2]),
        SYS_MADVISE | SYS_MSYNC | SYS_FADVISE64 => 0,
        SYS_CLOCK_GETTIME => sys_clock_gettime(a[0], a[1]),
        SYS_NANOSLEEP => sys_nanosleep(a[0]),
        SYS_CLOCK_NANOSLEEP => sys_clock_nanosleep(a[0], a[1], a[2]),
        SYS_UNAME => sys_uname(a[0]),
        SYS_GETRANDOM => sys_getrandom(a[0], a[1], a[2]),
        SYS_GETPID => 1,
        SYS_GETTID => sched::tid_of(me) as i64,
        SYS_SCHED_SETAFFINITY => sys_sched_setaffinity(me, a[0], a[1], a[2]),
        SYS_SCHED_GETAFFINITY => sys_sched_getaffinity(me, a[0], a[1], a[2]),
        SYS_SET_TID_ADDRESS => {
            sched::set_clear_tid(me, a[0]);
            sched::tid_of(me) as i64
        }
        SYS_GETPPID => 0,
        SYS_GETPGID | SYS_SETSID => 1,
        SYS_SETPGID => 0,
        SYS_GETUID | SYS_GETEUID | SYS_GETGID | SYS_GETEGID => 0,
        SYS_SCHED_YIELD => {
            sched::yield_now();
            0
        }
        SYS_GETRUSAGE => sys_getrusage(a[1]),
        SYS_RT_SIGACTION | SYS_RT_SIGPROCMASK | SYS_SIGALTSTACK | SYS_SETRLIMIT => 0,
        SYS_PRLIMIT64 => sys_prlimit64(a[3]),
        SYS_GETRLIMIT => sys_prlimit64(a[1]),
        SYS_WAIT4 => -ECHILD,
        SYS_FUTEX => sys_futex(a[0], a[1], a[2], a[3], a[4], a[5]),
        SYS_CLONE => sys_clone(a[0], a[1], a[2], a[3], a[4], f.elr),
        _ => {
            log_unknown(nr);
            -ENOSYS
        }
    };
    sched::note_sys(0, 0);
    if r < 0 && r != -EAGAIN && trace_on() {
        crate::puts("[sys] nr ");
        crate::put_u64(nr);
        crate::puts(" -> -");
        crate::put_u64((-r) as u64);
        crate::puts(" (thread ");
        crate::put_dec(me as u32);
        crate::puts(")\n");
    }
    f.x[0] = r as u64;
    frame
}
