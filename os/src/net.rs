//! Loopback networking for programs: stream sockets (AF_INET on 127.0.0.1,
//! AF_UNIX by path), socketpair, pipes and epoll bookkeeping. Everything is
//! in-kernel byte channels: a connection is two channels, one per direction.
//! Blocking waits use sched::block on the channel's address; every state
//! change wakes the channel and the global IO channel (epoll/poll waiters).
//! Buffers live at NETBUF_BASE (outside .bss).

use crate::gic;
use crate::sched;

pub const NETBUF_BASE: usize = 0x9400_0000;
pub const CHAN_BYTES: usize = 65536;
pub const MAX_CHAN: usize = 192; // 12 MiB
pub const MAX_SOCK: usize = 96;
pub const MAX_EP: usize = 8;
pub const EP_ITEMS: usize = 64;
pub const NONE: usize = usize::MAX;

pub const EAGAIN: i64 = 11;
pub const EPIPE: i64 = 32;
pub const ECONNREFUSED: i64 = 111;
pub const EADDRINUSE: i64 = 98;
pub const EINVAL: i64 = 22;
pub const ENOTCONN: i64 = 107;
pub const EISCONN: i64 = 106;
pub const ENFILE: i64 = 23;
pub const EINTR: i64 = 4;

/// The program is ending (proc.rs request_exit wakes every sleeper): a
/// program's thread waiting here goes back, so its next system call's entry
/// ends it, as the device reads and the waits on many files do (syscall.rs).
/// HOM3OS's own threads (the native screens' fetch from the app) wait on.
fn program_ending() -> bool {
    crate::proc::exiting() && crate::sched::is_user(crate::sched::current())
}

#[derive(Clone, Copy)]
pub struct Chan {
    pub used: bool,
    head: usize,
    count: usize,
    pub eof: bool,     // writer closed
    pub rclosed: bool, // reader closed
    pub rrefs: u32,    // open read ends (pipes, eventfds)
    pub wrefs: u32,    // open write ends
}

const CH0: Chan = Chan { used: false, head: 0, count: 0, eof: false, rclosed: false, rrefs: 1, wrefs: 1 };
static mut CHANS: [Chan; MAX_CHAN] = [CH0; MAX_CHAN];

#[derive(Clone, Copy, PartialEq)]
pub enum SState {
    Free,
    Unbound,
    Bound,
    Listening,
    Connected,
}

#[derive(Clone, Copy)]
pub struct Sock {
    pub state: SState,
    pub family: u16,
    pub port: u16,
    pub peer_port: u16,
    pub rx: usize,
    pub tx: usize,
    pub pending: [usize; 16],
    pub npending: usize,
    pub refs: u32,
}

const S0: Sock = Sock { state: SState::Free, family: 0, port: 0, peer_port: 0, rx: NONE, tx: NONE, pending: [NONE; 16], npending: 0, refs: 0 };
static mut SOCKS: [Sock; MAX_SOCK] = [S0; MAX_SOCK];

#[derive(Clone, Copy)]
pub struct EpItem {
    pub fd: i32,
    pub events: u32,
    pub data: u64,
}

#[derive(Clone, Copy)]
pub struct Epoll {
    pub used: bool,
    pub items: [EpItem; EP_ITEMS],
    pub n: usize,
}

const EI0: EpItem = EpItem { fd: -1, events: 0, data: 0 };
const EP0: Epoll = Epoll { used: false, items: [EI0; EP_ITEMS], n: 0 };
static mut EPOLLS: [Epoll; MAX_EP] = [EP0; MAX_EP];

static mut NEXT_PORT: u16 = 40000;
static mut IO_CHAN: u64 = 1; // waiters block on this address (epoll/poll)

fn chans() -> &'static mut [Chan; MAX_CHAN] {
    unsafe { &mut *core::ptr::addr_of_mut!(CHANS) }
}
fn socks() -> &'static mut [Sock; MAX_SOCK] {
    unsafe { &mut *core::ptr::addr_of_mut!(SOCKS) }
}
pub fn epolls() -> &'static mut [Epoll; MAX_EP] {
    unsafe { &mut *core::ptr::addr_of_mut!(EPOLLS) }
}

pub fn io_chan() -> u64 {
    core::ptr::addr_of!(IO_CHAN) as u64
}

fn chan_addr(id: usize) -> u64 {
    unsafe { core::ptr::addr_of!(CHANS[id]) as u64 }
}

fn sock_addr(id: usize) -> u64 {
    unsafe { core::ptr::addr_of!(SOCKS[id]) as u64 }
}

fn notify(chan: usize) {
    sched::wake(chan_addr(chan), usize::MAX);
    sched::wake(io_chan(), usize::MAX);
}

/// Wake whoever waits on this channel (eventfd writes).
pub fn chan_notify(chan: usize) {
    if chan < MAX_CHAN {
        notify(chan);
    }
}

// ------------------------------------------------------------- channels
pub fn chan_new() -> Option<usize> {
    gic::critical(|| {
        let c = chans();
        for i in 0..MAX_CHAN {
            if !c[i].used {
                c[i] = CH0;
                c[i].used = true;
                return Some(i);
            }
        }
        None
    })
}

fn chan_data(id: usize) -> *mut u8 {
    (NETBUF_BASE + id * CHAN_BYTES) as *mut u8
}

pub fn chan_count(id: usize) -> usize {
    chans()[id].count
}

pub fn chan_eof(id: usize) -> bool {
    chans()[id].eof
}

pub fn chan_space(id: usize) -> usize {
    CHAN_BYTES - chans()[id].count
}

pub fn chan_rclosed(id: usize) -> bool {
    chans()[id].rclosed
}

/// Copy out up to buf.len() bytes (no blocking). Returns bytes copied.
pub fn chan_take(id: usize, buf: &mut [u8]) -> usize {
    gic::critical(|| {
        let c = &mut chans()[id];
        let n = c.count.min(buf.len());
        let base = chan_data(id);
        for i in 0..n {
            buf[i] = unsafe { *base.add((c.head + i) % CHAN_BYTES) };
        }
        c.head = (c.head + n) % CHAN_BYTES;
        c.count -= n;
        n
    })
}

/// Copy in as much as fits (no blocking). Returns bytes stored.
pub fn chan_put(id: usize, data: &[u8]) -> usize {
    gic::critical(|| {
        let c = &mut chans()[id];
        let n = (CHAN_BYTES - c.count).min(data.len());
        let base = chan_data(id);
        let tail = (c.head + c.count) % CHAN_BYTES;
        for i in 0..n {
            unsafe { *base.add((tail + i) % CHAN_BYTES) = data[i] };
        }
        c.count += n;
        n
    })
}

fn chan_release(id: usize) {
    let c = chans();
    if id < MAX_CHAN && c[id].used && c[id].eof && c[id].rclosed {
        c[id].used = false;
    }
}

/// One more open write end (dup of a pipe's write side).
pub fn chan_ref_write(id: usize) {
    if id < MAX_CHAN {
        gic::critical(|| chans()[id].wrefs += 1);
    }
}

pub fn chan_ref_read(id: usize) {
    if id < MAX_CHAN {
        gic::critical(|| chans()[id].rrefs += 1);
    }
}

/// Drop a write end; the last one marks EOF for the reader.
pub fn chan_close_write(id: usize) {
    if id >= MAX_CHAN {
        return;
    }
    let last = gic::critical(|| {
        let c = &mut chans()[id];
        c.wrefs = c.wrefs.saturating_sub(1);
        if c.wrefs == 0 {
            c.eof = true;
        }
        c.wrefs == 0
    });
    if last {
        notify(id);
        chan_release(id);
    }
}

/// Drop a read end; the last one makes writes fail with EPIPE.
pub fn chan_close_read(id: usize) {
    if id >= MAX_CHAN {
        return;
    }
    let last = gic::critical(|| {
        let c = &mut chans()[id];
        c.rrefs = c.rrefs.saturating_sub(1);
        if c.rrefs == 0 {
            c.rclosed = true;
        }
        c.rrefs == 0
    });
    if last {
        notify(id);
        chan_release(id);
    }
}

/// Blocking/non-blocking read from a channel.
pub fn chan_read(id: usize, buf: &mut [u8], nonblock: bool, deadline_ms: Option<u64>) -> i64 {
    if buf.is_empty() {
        return 0;
    }
    loop {
        let n = chan_take(id, buf);
        if n > 0 {
            notify(id); // space for the writer
            return n as i64;
        }
        if chan_eof(id) {
            return 0;
        }
        if nonblock {
            return -EAGAIN;
        }
        if program_ending() {
            return -EINTR;
        }
        // a program's thread with no deadline looks again each second: a
        // request to end that came between the look above and this sleep is
        // seen within one (the other waits here sleep a second at a time)
        let wait = if deadline_ms.is_none() && crate::sched::is_user(crate::sched::current()) { Some(1000) } else { deadline_ms };
        if !sched::block(chan_addr(id), wait) && deadline_ms.is_some() {
            return -EAGAIN;
        }
    }
}

/// Blocking/non-blocking write to a channel (all of `data` unless nonblock).
pub fn chan_write(id: usize, data: &[u8], nonblock: bool) -> i64 {
    let mut done = 0usize;
    while done < data.len() {
        if chan_rclosed(id) {
            return if done > 0 { done as i64 } else { -EPIPE };
        }
        let n = chan_put(id, &data[done..]);
        if n > 0 {
            done += n;
            notify(id);
            continue;
        }
        if nonblock {
            return if done > 0 { done as i64 } else { -EAGAIN };
        }
        if program_ending() {
            return if done > 0 { done as i64 } else { -EINTR };
        }
        let _ = sched::block(chan_addr(id), Some(1000));
    }
    done as i64
}

// ------------------------------------------------------------- sockets
pub fn sock(id: usize) -> Option<Sock> {
    let s = socks();
    if id < MAX_SOCK && s[id].state != SState::Free {
        Some(s[id])
    } else {
        None
    }
}

pub fn sock_new(family: u16) -> Option<usize> {
    gic::critical(|| {
        let s = socks();
        for i in 0..MAX_SOCK {
            if s[i].state == SState::Free {
                s[i] = S0;
                s[i].state = SState::Unbound;
                s[i].family = family;
                s[i].refs = 1;
                return Some(i);
            }
        }
        None
    })
}

pub fn sock_ref(id: usize) {
    gic::critical(|| socks()[id].refs += 1);
}

fn alloc_port() -> u16 {
    let p = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NEXT_PORT)) };
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NEXT_PORT), if p >= 60000 { 40000 } else { p + 1 }) };
    p
}

fn find_listener(family: u16, port: u16) -> Option<usize> {
    let s = socks();
    for i in 0..MAX_SOCK {
        if s[i].state == SState::Listening && s[i].family == family && s[i].port == port {
            return Some(i);
        }
    }
    None
}

pub fn bind(id: usize, port: u16) -> i64 {
    let s = socks();
    if s[id].state != SState::Unbound {
        return -EINVAL;
    }
    let p = if port == 0 { alloc_port() } else { port };
    for i in 0..MAX_SOCK {
        if i != id && s[i].state != SState::Free && s[i].state != SState::Unbound && s[i].family == s[id].family && s[i].port == p && s[i].state == SState::Listening {
            return -EADDRINUSE;
        }
    }
    s[id].port = p;
    s[id].state = SState::Bound;
    0
}

pub fn listen(id: usize) -> i64 {
    let s = socks();
    if s[id].state == SState::Unbound {
        s[id].port = alloc_port();
    } else if s[id].state != SState::Bound {
        return -EINVAL;
    }
    s[id].state = SState::Listening;
    0
}

/// Connect to a listener on this family/port. Loopback completes at once.
pub fn connect(id: usize, port: u16) -> i64 {
    let fam = socks()[id].family;
    if socks()[id].state == SState::Connected {
        return -EISCONN;
    }
    let l = match find_listener(fam, port) {
        Some(l) => l,
        None => return -ECONNREFUSED,
    };
    if socks()[l].npending >= 16 {
        return -ECONNREFUSED;
    }
    let a = match chan_new() {
        Some(a) => a,
        None => return -ENFILE,
    };
    let b = match chan_new() {
        Some(b) => b,
        None => {
            chans()[a].used = false;
            return -ENFILE;
        }
    };
    // the accepted side
    let peer = match sock_new(fam) {
        Some(p) => p,
        None => {
            chans()[a].used = false;
            chans()[b].used = false;
            return -ENFILE;
        }
    };
    gic::critical(|| {
        let s = socks();
        if s[id].port == 0 {
            s[id].port = alloc_port();
        }
        s[id].tx = a;
        s[id].rx = b;
        s[id].peer_port = port;
        s[id].state = SState::Connected;
        s[peer].tx = b;
        s[peer].rx = a;
        s[peer].port = port;
        s[peer].peer_port = s[id].port;
        s[peer].state = SState::Connected;
        let n = s[l].npending;
        s[l].pending[n] = peer;
        s[l].npending = n + 1;
    });
    sched::wake(sock_addr(l), usize::MAX);
    sched::wake(io_chan(), usize::MAX);
    0
}

/// Take a pending connection: Some(sock id), or None when nothing is queued.
pub fn accept_pending(id: usize) -> Option<usize> {
    gic::critical(|| {
        let s = socks();
        if s[id].state != SState::Listening || s[id].npending == 0 {
            return None;
        }
        let p = s[id].pending[0];
        for k in 1..s[id].npending {
            s[id].pending[k - 1] = s[id].pending[k];
        }
        s[id].npending -= 1;
        Some(p)
    })
}

pub fn accept(id: usize, nonblock: bool) -> i64 {
    loop {
        if socks()[id].state != SState::Listening {
            return -EINVAL;
        }
        if let Some(p) = accept_pending(id) {
            return p as i64;
        }
        if nonblock {
            return -EAGAIN;
        }
        if program_ending() {
            return -EINTR;
        }
        let _ = sched::block(sock_addr(id), Some(1000));
    }
}

pub fn recv(id: usize, buf: &mut [u8], nonblock: bool) -> i64 {
    let s = socks()[id];
    if s.state != SState::Connected {
        return -ENOTCONN;
    }
    chan_read(s.rx, buf, nonblock, None)
}

pub fn send(id: usize, data: &[u8], nonblock: bool) -> i64 {
    let s = socks()[id];
    if s.state != SState::Connected {
        return -ENOTCONN;
    }
    chan_write(s.tx, data, nonblock)
}

pub fn shutdown(id: usize, how: u64) -> i64 {
    let s = socks()[id];
    if s.state != SState::Connected {
        return -ENOTCONN;
    }
    if how == 1 || how == 2 {
        chan_close_write(s.tx);
    }
    if how == 0 || how == 2 {
        chan_close_read(s.rx);
    }
    0
}

/// Drop one reference; the last one closes the socket.
pub fn close(id: usize) {
    let last = gic::critical(|| {
        let s = socks();
        if s[id].state == SState::Free {
            return false;
        }
        s[id].refs = s[id].refs.saturating_sub(1);
        s[id].refs == 0
    });
    if !last {
        return;
    }
    let s = socks()[id];
    if s.state == SState::Connected {
        chan_close_write(s.tx);
        chan_close_read(s.rx);
    }
    if s.state == SState::Listening {
        for k in 0..s.npending {
            let p = s.pending[k];
            if p < MAX_SOCK {
                close(p);
            }
        }
    }
    gic::critical(|| socks()[id].state = SState::Free);
    sched::wake(sock_addr(id), usize::MAX);
    sched::wake(io_chan(), usize::MAX);
}

/// Two connected sockets (socketpair).
pub fn pair(family: u16) -> Option<(usize, usize)> {
    let a = sock_new(family)?;
    let b = match sock_new(family) {
        Some(b) => b,
        None => {
            socks()[a].state = SState::Free;
            return None;
        }
    };
    let ca = chan_new();
    let cb = chan_new();
    match (ca, cb) {
        (Some(ca), Some(cb)) => {
            let s = socks();
            s[a].tx = ca;
            s[a].rx = cb;
            s[b].tx = cb;
            s[b].rx = ca;
            s[a].state = SState::Connected;
            s[b].state = SState::Connected;
            Some((a, b))
        }
        _ => {
            if let Some(c) = ca {
                chans()[c].used = false;
            }
            if let Some(c) = cb {
                chans()[c].used = false;
            }
            socks()[a].state = SState::Free;
            socks()[b].state = SState::Free;
            None
        }
    }
}

/// Readiness for epoll/poll: (readable, writable, hangup).
pub fn sock_ready(id: usize) -> (bool, bool, bool) {
    let s = socks()[id];
    match s.state {
        SState::Listening => (s.npending > 0, false, false),
        SState::Connected => {
            let r = chan_count(s.rx) > 0 || chan_eof(s.rx);
            let w = chan_space(s.tx) > 0 || chan_rclosed(s.tx);
            let hup = chan_eof(s.rx) && chan_rclosed(s.tx);
            (r, w, hup)
        }
        _ => (false, true, false),
    }
}

pub fn chan_ready(id: usize, write_end: bool) -> (bool, bool, bool) {
    if write_end {
        (false, chan_space(id) > 0 || chan_rclosed(id), chan_rclosed(id))
    } else {
        (chan_count(id) > 0 || chan_eof(id), false, chan_eof(id))
    }
}

/// Hash a unix socket path to a port number (bind/connect by name).
pub fn unix_port(path: &[u8]) -> u16 {
    let mut h: u32 = 2166136261;
    for &b in path {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    50000 + (h % 10000) as u16
}

// ------------------------------------------------------------- epoll
pub fn epoll_new() -> Option<usize> {
    let e = epolls();
    for i in 0..MAX_EP {
        if !e[i].used {
            e[i] = EP0;
            e[i].used = true;
            return Some(i);
        }
    }
    None
}

pub fn epoll_close(id: usize) {
    if id < MAX_EP {
        epolls()[id].used = false;
    }
}

/// op: 1 add, 2 del, 3 mod. Returns -errno.
pub fn epoll_ctl(id: usize, op: u64, fd: i32, events: u32, data: u64) -> i64 {
    if id >= MAX_EP || !epolls()[id].used {
        return -9;
    }
    let e = &mut epolls()[id];
    let mut at = NONE;
    for k in 0..e.n {
        if e.items[k].fd == fd {
            at = k;
        }
    }
    match op {
        1 => {
            if at != NONE {
                return -17; // EEXIST
            }
            if e.n >= EP_ITEMS {
                return -28; // ENOSPC
            }
            e.items[e.n] = EpItem { fd, events, data };
            e.n += 1;
            0
        }
        2 => {
            if at == NONE {
                return -2;
            }
            for k in at + 1..e.n {
                e.items[k - 1] = e.items[k];
            }
            e.n -= 1;
            0
        }
        3 => {
            if at == NONE {
                return -2;
            }
            e.items[at].events = events;
            e.items[at].data = data;
            0
        }
        _ => -EINVAL,
    }
}

/// Drop every registration of `fd` (on close).
pub fn epoll_forget(fd: i32) {
    let e = epolls();
    for i in 0..MAX_EP {
        if !e[i].used {
            continue;
        }
        let mut k = 0;
        while k < e[i].n {
            if e[i].items[k].fd == fd {
                for m in k + 1..e[i].n {
                    e[i].items[m - 1] = e[i].items[m];
                }
                e[i].n -= 1;
            } else {
                k += 1;
            }
        }
    }
}

/// The listening sockets, (family, port) each: what `security` reports.
pub fn listening(out: &mut [(u16, u16); 16]) -> usize {
    let s = socks();
    let mut n = 0usize;
    for i in 0..MAX_SOCK {
        if s[i].state == SState::Listening && n < 16 {
            out[n] = (s[i].family, s[i].port);
            n += 1;
        }
    }
    n
}

/// A listener is bound on this port? (status line)
pub fn listening_on(port: u16) -> bool {
    find_listener(2, port).is_some()
}

pub fn stats() -> (usize, usize, usize) {
    let s = socks();
    let c = chans();
    let mut ns = 0;
    let mut nl = 0;
    let mut nc = 0;
    for i in 0..MAX_SOCK {
        if s[i].state != SState::Free {
            ns += 1;
        }
        if s[i].state == SState::Listening {
            nl += 1;
        }
    }
    for i in 0..MAX_CHAN {
        if c[i].used {
            nc += 1;
        }
    }
    (ns, nl, nc)
}

pub fn list() {
    let s = socks();
    for i in 0..MAX_SOCK {
        if s[i].state == SState::Free {
            continue;
        }
        crate::puts("  sock ");
        crate::put_dec(i as u32);
        crate::puts(match s[i].state {
            SState::Listening => " listening :",
            SState::Connected => " connected :",
            SState::Bound => " bound :",
            _ => " open :",
        });
        crate::put_dec(s[i].port as u32);
        if s[i].state == SState::Connected {
            crate::puts(" <-> :");
            crate::put_dec(s[i].peer_port as u32);
            crate::puts("  rx ");
            crate::put_dec(chan_count(s[i].rx) as u32);
            crate::puts(" tx ");
            crate::put_dec(chan_count(s[i].tx) as u32);
        }
        crate::puts("\n");
    }
}

/// Kernel-side HTTP request over loopback (the terminal's `http` command and
/// the DESK's screen fetches). HTTP/1.0, Connection: close; POST bodies are
/// JSON. Returns the bytes received into `out` (status line and headers
/// included).
pub fn http_request(port: u16, post: bool, path: &[u8], body: &[u8], out: &mut [u8], timeout_ms: u64) -> Result<usize, &'static str> {
    let id = sock_new(2).ok_or("no socket slot")?;
    let r = connect(id, port);
    if r < 0 {
        close(id);
        return Err(if r == -ECONNREFUSED { "nothing is listening on that port" } else { "connect failed" });
    }
    let _ = send(id, if post { b"POST " as &[u8] } else { b"GET " as &[u8] }, false);
    let _ = send(id, path, false);
    let _ = send(id, b" HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\nUser-Agent: hom3os\r\nAccept: application/json\r\n", false);
    if post {
        let mut num = [0u8; 20];
        let mut tmp = [0u8; 20];
        let mut v = body.len();
        let mut n = 0;
        if v == 0 {
            tmp[0] = b'0';
            n = 1;
        }
        while v > 0 && n < 20 {
            tmp[n] = b'0' + (v % 10) as u8;
            v /= 10;
            n += 1;
        }
        for i in 0..n {
            num[i] = tmp[n - 1 - i];
        }
        let _ = send(id, b"Content-Type: application/json\r\nContent-Length: ", false);
        let _ = send(id, &num[..n], false);
        let _ = send(id, b"\r\n", false);
    }
    let _ = send(id, b"\r\n", false);
    if post && !body.is_empty() {
        let _ = send(id, body, false);
    }
    let s = socks()[id];
    let t0 = crate::time::uptime_ms_raw();
    let mut got = 0usize;
    while got < out.len() {
        let elapsed = crate::time::uptime_ms_raw().saturating_sub(t0);
        if elapsed >= timeout_ms {
            break;
        }
        let n = chan_read(s.rx, &mut out[got..], false, Some(timeout_ms - elapsed));
        if n <= 0 {
            break;
        }
        got += n as usize;
    }
    close(id);
    if got == 0 {
        Err("no response (timeout)")
    } else {
        Ok(got)
    }
}

/// GET for the terminal's `http` command.
pub fn http_get(port: u16, path: &str, out: &mut [u8], timeout_ms: u64) -> Result<usize, &'static str> {
    http_request(port, false, path.as_bytes(), &[], out, timeout_ms)
}

pub fn chan_peek(id: usize, buf: &mut [u8]) -> usize {
    gic::critical(|| {
        let c = &chans()[id];
        let n = c.count.min(buf.len());
        let base = chan_data(id);
        for i in 0..n {
            buf[i] = unsafe { *base.add((c.head + i) % CHAN_BYTES) };
        }
        n
    })
}
