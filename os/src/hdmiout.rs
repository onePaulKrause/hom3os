//! /dev/hom3/hdmi: the HDMI monitor as a program's second surface. The same
//! calls as /dev/hom3/screen (docs/OS-ABI.md: SCREEN_INFO, SCREEN_PRESENT, the
//! same structs), at the monitor's mode, no touch. While a program holds it
//! the shell's mirror of the panel stops and Esmart0 scans the program's
//! frames 1:1; on the last close, the program's end or a crash, the mirror
//! returns as it was.
//!
//! Two buffers in their own 16 MiB non-cacheable region (link.ld
//! __hdmi_start..__hdmi_end; every mode the HDMI stage picks fits 8 MiB). A
//! present catches the hidden buffer up with the frame on screen, copies its
//! rectangles into it, flips at the monitor's next frame start and returns
//! once the display controller has taken the new frame: presents are paced
//! by the monitor itself and never tear (the panel's present, screen.rs,
//! works the same way).
//!
//! Hot-plug: a monitor removed, put back or replaced bumps a generation.
//! The holder's next PRESENT returns ESTALE until it calls SCREEN_INFO
//! again, and its fd polls readable meanwhile; with no monitor, SCREEN_INFO
//! reports 0x0 (not offered) and PRESENT is ENODEV. A program holding the
//! surface across a re-plug gets it back at the new mode.
//!
//! The monitor as a program's main screen: on a board with no panel wired
//! (board::panel) for any program that holds it, on a board with a panel for
//! one that asks (SCREEN_MAIN). Its page is then in front and the mouse and
//! the keys are its; the monitor's top band brings HOM3OS's screens over it
//! (go_away), and HOM3 or the swipe back returns (come_back). Behind the PIN
//! gate, or while the monitor shows HOM3OS's view, the program's frames are
//! kept in its buffers, not shown, so its latest page comes back at once.

use crate::{gic, sched};

const ENODEV: i64 = 19;
const EBUSY: i64 = 16;
const EPERM: i64 = 1;
const EINVAL: i64 = 22;
const EFAULT: i64 = 14;
const ESTALE: i64 = 116;
const FOURCC_XR24: u32 = 0x3432_5258;
const SCREEN_INFO: u64 = 0x8020_4801;
const SCREEN_PRESENT: u64 = 0x4018_4802;
/// _IO('H', 3), the argument 1 or 0: the monitor is (1) or is not (0) the
/// holder's main screen. A board with no panel makes it main for any holder.
const SCREEN_MAIN: u64 = 0x4803;
const MAX_RECTS: usize = 64;
/// each buffer's room: every mode the HDMI stage picks fits it
const BUF_ROOM: usize = 0x80_0000;

extern "C" {
    static __hdmi_start: u8;
    static __hdmi_end: u8;
}

fn user_ok(p: usize, len: usize) -> bool {
    len == 0 || crate::proc::in_user(p, len)
}
fn user_mut(p: u64, len: usize) -> Option<&'static mut [u8]> {
    if p == 0 || !user_ok(p as usize, len) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts_mut(p as *mut u8, len) })
}
fn user_ref(p: u64, len: usize) -> Option<&'static [u8]> {
    if p == 0 || !user_ok(p as usize, len) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(p as *const u8, len) })
}

/// The mirror as the shell set it up (restored on release).
#[derive(Clone, Copy)]
struct Mirror {
    vp: usize,
    src_w: u32,
    src_h: u32,
    pitch: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

#[derive(Clone, Copy)]
struct Out {
    /// a monitor is up and a frame of its mode fits a buffer
    ready: bool,
    vp: usize,
    w: usize,
    h: usize,
    refresh_mhz: u32,
    mirror: Mirror,
}

const NONE: Out = Out { ready: false, vp: 0, w: 0, h: 0, refresh_mhz: 0, mirror: Mirror { vp: 0, src_w: 0, src_h: 0, pitch: 0, x: 0, y: 0, w: 0, h: 0 } };

static mut OUT: Out = NONE;
static mut OWNED: bool = false;
static mut REFS: u32 = 0;
/// bumped at every monitor change; SEEN is the holder's view of it
static mut GEN: u32 = 0;
static mut SEEN: u32 = 0;
/// which buffer is on screen, and whether the hidden one matches it but for LAST
static mut FRONT: usize = 0;
static mut BACK_VALID: bool = false;
/// the last frame's rectangles (x0, y0, x1, y1), for the hidden buffer's catch-up
static mut LAST: [[u32; 4]; MAX_RECTS] = [[0; 4]; MAX_RECTS];
static mut LAST_N: usize = 0;
static mut LAST_FULL: bool = false;
/// since the program took the monitor (or got it back): when, how many
/// frames, and whether "nothing shown" was said
static mut TAKEN_MS: u64 = 0;
static mut FRAMES: u64 = 0;
static mut IDLE_SAID: bool = false;

fn out() -> Out {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(OUT)) }
}
fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}
fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}
fn generation() -> u32 {
    rv(core::ptr::addr_of!(GEN))
}

/// The region's two buffers.
fn region() -> (usize, usize) {
    let s = core::ptr::addr_of!(__hdmi_start) as usize;
    let e = core::ptr::addr_of!(__hdmi_end) as usize;
    (s, e)
}
fn buf_addr(i: usize) -> usize {
    region().0 + (i & 1) * BUF_ROOM
}

/// A monitor change: the holder is told (ESTALE, poll readable).
fn bump() {
    wv(core::ptr::addr_of_mut!(GEN), generation().wrapping_add(1));
    sched::wake(crate::net::io_chan(), usize::MAX);
}

pub fn owned() -> bool {
    rv(core::ptr::addr_of!(OWNED))
}

/// The holder's view is out of date: its fd polls readable.
pub fn changed() -> bool {
    owned() && generation() != rv(core::ptr::addr_of!(SEEN))
}

fn vop(vp: usize) -> crate::vop2::Vop {
    crate::vop2::Vop { base: crate::panel::VOP2_BASE, vp }
}

/// The shell's mirror stage (stages.rs) has a monitor up: its mode and video
/// port, and the mirror's geometry to restore. A program holding the
/// surface (a re-plug) gets it back at this mode.
#[allow(clippy::too_many_arguments)]
pub fn configure(vp: usize, mode: &crate::calc::Mode, src_w: u32, src_h: u32, pitch: u32, x: u32, y: u32, w: u32, h: u32) {
    let (s, e) = region();
    let need = mode.hdisplay as usize * mode.vdisplay as usize * 4;
    let refresh = if mode.htotal > 0 && mode.vtotal > 0 { (mode.clock_khz as u64 * 1_000_000 / (mode.htotal as u64 * mode.vtotal as u64)) as u32 } else { 60_000 };
    let o = Out {
        ready: e > s && e - s >= 2 * BUF_ROOM && need <= BUF_ROOM,
        vp,
        w: mode.hdisplay as usize,
        h: mode.vdisplay as usize,
        refresh_mhz: refresh,
        mirror: Mirror { vp, src_w, src_h, pitch, x, y, w, h },
    };
    wv(core::ptr::addr_of_mut!(OUT), o);
    bump();
    crate::puts("    hdmi: /dev/hom3/hdmi ");
    if o.ready {
        crate::puts("ready for programs: ");
        crate::put_dec(o.w as u32);
        crate::puts("x");
        crate::put_dec(o.h as u32);
        crate::puts(" XR24, two buffers, flips at the monitor's frame start");
        if owned() {
            attach();
            if following() && !rv(core::ptr::addr_of!(COVERED)) {
                mirror_on();
            }
            crate::puts("; the program holding it has it back");
        }
        crate::puts("\n");
    } else {
        crate::puts("not offered: a frame of this mode needs ");
        crate::put_dec((need / 1024) as u32);
        crate::puts(" KiB, a buffer holds ");
        crate::put_dec((BUF_ROOM / 1024) as u32);
        crate::puts(" KiB\n");
    }
}

/// The monitor was removed (stages::hdmi_off): no surface until one is back.
pub fn monitor_gone() {
    let mut o = out();
    o.ready = false;
    wv(core::ptr::addr_of_mut!(OUT), o);
    bump();
}

/// The program's frames on the monitor: both buffers black, the mirror
/// off, Esmart0 on the front buffer 1:1.
fn attach() {
    let o = out();
    let words = o.w * o.h;
    for b in 0..2 {
        let p = buf_addr(b) as *mut u32;
        for i in 0..words {
            unsafe { core::ptr::write_volatile(p.add(i), 0) };
        }
    }
    wv(core::ptr::addr_of_mut!(FRONT), 0);
    wv(core::ptr::addr_of_mut!(BACK_VALID), true);
    wv(core::ptr::addr_of_mut!(LAST_N), 0);
    wv(core::ptr::addr_of_mut!(LAST_FULL), false);
    wv(core::ptr::addr_of_mut!(TAKEN_MS), crate::time::uptime_ms_raw());
    wv(core::ptr::addr_of_mut!(FRAMES), 0);
    wv(core::ptr::addr_of_mut!(IDLE_SAID), false);
    wv(core::ptr::addr_of_mut!(AUTO), false);
    if following() || rv(core::ptr::addr_of!(AWAY)) || rv(core::ptr::addr_of!(COVERED)) {
        mirror_on(); // HOM3OS's view stays in front: the program's frames are kept for later
        return;
    }
    crate::screen::set_mirror(None);
    let v = vop(o.vp);
    v.window_scaled(&crate::vop2::ESMART0, buf_addr(0) as u32, o.w as u32, o.h as u32, (o.w * 4) as u32, 0, 0, o.w as u32, o.h as u32);
    v.cfg_done();
}

/// open: the monitor as the program's, black until the first present.
/// The surface is not offered at all (main.rs: the device tree lies in it).
static WITHHELD: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn withhold() {
    WITHHELD.store(true, core::sync::atomic::Ordering::Relaxed);
}

pub fn claim() -> Result<(), i64> {
    if !out().ready || WITHHELD.load(core::sync::atomic::Ordering::Relaxed) {
        return Err(-ENODEV);
    }
    let took = gic::critical(|| {
        if owned() {
            false
        } else {
            wv(core::ptr::addr_of_mut!(OWNED), true);
            wv(core::ptr::addr_of_mut!(REFS), 1);
            true
        }
    });
    if !took {
        return Err(-EBUSY);
    }
    wv(core::ptr::addr_of_mut!(SEEN), generation());
    wv(core::ptr::addr_of_mut!(MAIN), false);
    wv(core::ptr::addr_of_mut!(AWAY), false);
    attach();
    Ok(())
}

pub fn add_ref() {
    gic::critical(|| wv(core::ptr::addr_of_mut!(REFS), rv(core::ptr::addr_of!(REFS)) + 1));
}

pub fn drop_ref() {
    let last = gic::critical(|| {
        let n = rv(core::ptr::addr_of!(REFS)).saturating_sub(1);
        wv(core::ptr::addr_of_mut!(REFS), n);
        n == 0
    });
    if last {
        release();
    }
}

// The PIN gate closed: the monitor shows the panel's view (the lock screen)
// rather than the program's own surface; the program keeps its claim and its
// frames are dropped until the gate opens.
static mut COVERED: bool = false;

pub fn cover() {
    wv(core::ptr::addr_of_mut!(COVERED), true);
    let o = out();
    if !owned() || !o.ready {
        return;
    }
    let m = o.mirror;
    let v = vop(m.vp);
    v.window_scaled(&crate::vop2::ESMART0, crate::screen::front_addr() as u32, m.src_w, m.src_h, m.pitch, m.x, m.y, m.w, m.h);
    crate::screen::set_mirror(Some(m.vp));
    v.cfg_done();
}

pub fn uncover() {
    wv(core::ptr::addr_of_mut!(COVERED), false);
    if owned() && out().ready {
        if following() || rv(core::ptr::addr_of!(AWAY)) {
            mirror_on(); // the user's choice outlasts the gate, and so do HOM3OS's screens
        } else if rv(core::ptr::addr_of!(FRAMES)) > 0 {
            show_program(); // its frames were kept behind the gate: its latest page at once
        } else {
            attach(); // black until the program presents; check_idle mirrors the panel if it does not
        }
    }
}

// The monitor as the holder's main screen (SCREEN_MAIN; a board with no panel
// makes it main for any holder), and HOM3OS's screens brought over it by its
// top band (AWAY) until HOM3 or the swipe back returns to it.
static mut MAIN: bool = false;
static mut AWAY: bool = false;

/// The monitor is the main screen of the program that holds it.
pub fn main_screen() -> bool {
    owned() && out().ready && (rv(core::ptr::addr_of!(MAIN)) || crate::board::panel().is_none())
}

/// The program's page is in front on its main screen, the monitor: the mouse
/// and the keys are its (usb.rs, screen.rs), HOM3OS's own screens take none.
pub fn main_showing() -> bool {
    main_screen() && !rv(core::ptr::addr_of!(AWAY)) && !following() && !rv(core::ptr::addr_of!(COVERED)) && !crate::screen::gated()
}

/// HOM3OS's screens are over the program's main page on the monitor.
pub fn away() -> bool {
    main_screen() && rv(core::ptr::addr_of!(AWAY))
}

/// The monitor's band (usb.rs): HOM3OS's view over the program's page. The
/// program keeps its claim and its frames land in its buffers meanwhile.
pub fn go_away() {
    if !main_showing() {
        return;
    }
    wv(core::ptr::addr_of_mut!(AWAY), true);
    mirror_on();
}

/// HOM3 or the swipe back: the program's latest page in front again. True
/// when the monitor went back to it.
pub fn come_back() -> bool {
    if !rv(core::ptr::addr_of!(AWAY)) {
        return false;
    }
    wv(core::ptr::addr_of_mut!(AWAY), false);
    if owned() && out().ready && !following() && !rv(core::ptr::addr_of!(COVERED)) {
        show_program();
        return true;
    }
    false
}

/// The monitor's mode (w, h) and where the mirror puts the panel's view on it
/// (x, y, w, h), for the pointer's pace (usb.rs); None with no monitor.
pub fn geometry() -> Option<((u32, u32), (u32, u32, u32, u32))> {
    let o = out();
    if !o.ready {
        return None;
    }
    let m = o.mirror;
    Some(((o.w as u32, o.h as u32), (m.x, m.y, m.w, m.h)))
}

// The user put the panel's view on the monitor while a program holds it
// (`monitor panel`, BOOT > Monitor): HOM3 Linux's window when it is on the
// panel, HOM3OS's screens otherwise. The program keeps its claim and its
// frames keep landing in its buffers, only not flipped onto the screen, so
// `monitor app` shows its latest page at once.
// A board with no panel (board::panel) has the monitor as its only
// screen: a program that holds it is in front there (main_screen), and the
// monitor's band brings HOM3OS's screens over it.
static mut FOLLOW: bool = false;
// The monitor mirrors the panel because the program that holds it has shown
// nothing since it took it (or since a re-plug): never a black monitor for a
// program that is slow or stuck. Its first frame takes the monitor back.
static mut AUTO: bool = false;

pub fn following() -> bool {
    rv(core::ptr::addr_of!(FOLLOW))
}

/// The monitor as the panel's mirror, on whatever the panel shows now.
fn mirror_on() {
    let m = out().mirror;
    let v = vop(m.vp);
    v.window_scaled(&crate::vop2::ESMART0, crate::screen::panel_addr() as u32, m.src_w, m.src_h, m.pitch, m.x, m.y, m.w, m.h);
    crate::screen::set_mirror(Some(m.vp));
    v.cfg_done();
}

/// The program's latest frame back on the monitor, 1:1, not cleared.
fn show_program() {
    let o = out();
    crate::screen::set_mirror(None);
    let f = rv(core::ptr::addr_of!(FRONT));
    let v = vop(o.vp);
    v.window_scaled(&crate::vop2::ESMART0, buf_addr(f) as u32, o.w as u32, o.h as u32, (o.w * 4) as u32, 0, 0, o.w as u32, o.h as u32);
    v.cfg_done();
}

/// What the monitor shows while a program holds it: the panel's view (true)
/// or the program's own page. False when no program holds it (then it
/// mirrors the panel anyway).
pub fn follow_panel(on: bool) -> bool {
    wv(core::ptr::addr_of_mut!(FOLLOW), on);
    wv(core::ptr::addr_of_mut!(AUTO), false); // the user's choice from here on
    if !owned() || !out().ready {
        return false;
    }
    if !rv(core::ptr::addr_of!(COVERED)) {
        if on || rv(core::ptr::addr_of!(AWAY)) {
            mirror_on();
        } else {
            show_program();
        }
    }
    true
}

/// The monitor back to the shell: the mirror of the panel as before. With
/// no monitor (removed while held) there is nothing to restore: hdmi_off
/// took the mirror down, and the next plug-in brings it up.
pub fn release() {
    let was = gic::critical(|| {
        let was = owned();
        wv(core::ptr::addr_of_mut!(OWNED), false);
        wv(core::ptr::addr_of_mut!(REFS), 0);
        was
    });
    wv(core::ptr::addr_of_mut!(MAIN), false);
    wv(core::ptr::addr_of_mut!(AWAY), false);
    let o = out();
    if !was || !o.ready {
        return;
    }
    let m = o.mirror;
    let v = vop(m.vp);
    v.window_scaled(&crate::vop2::ESMART0, crate::screen::front_addr() as u32, m.src_w, m.src_h, m.pitch, m.x, m.y, m.w, m.h);
    crate::screen::set_mirror(Some(m.vp));
    v.cfg_done();
}

/// A rectangle {x, y, w, h} clipped to the mode as (x0, y0, x1, y1).
fn clip(r: &[u32; 4], w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    let x0 = (r[0] as usize).min(w);
    let y0 = (r[1] as usize).min(h);
    let x1 = (r[0] as usize).saturating_add(r[2] as usize).min(w);
    let y1 = (r[1] as usize).saturating_add(r[3] as usize).min(h);
    if x1 > x0 && y1 > y0 { Some((x0, y0, x1, y1)) } else { None }
}

/// Rows of a clipped rectangle from one buffer to another (strides in bytes).
fn copy_rect(src: usize, sstride: usize, dst: usize, dstride: usize, c: (usize, usize, usize, usize)) {
    let (x0, y0, x1, y1) = c;
    let bytes = (x1 - x0) * 4;
    for y in y0..y1 {
        let s = (src + y * sstride + x0 * 4) as *const u8;
        let d = (dst + y * dstride + x0 * 4) as *mut u8;
        unsafe { core::ptr::copy_nonoverlapping(s, d, bytes) };
    }
}

/// Rectangles of the program's buffer onto the monitor, at its next frame.
pub fn present(buf: usize, stride: usize, rects: &[[u32; 4]]) -> i64 {
    if !owned() {
        return -EPERM;
    }
    if generation() != rv(core::ptr::addr_of!(SEEN)) {
        return -ESTALE;
    }
    let o = out();
    if !o.ready {
        return -ENODEV;
    }
    if buf == 0 || stride < 4 || stride % 4 != 0 {
        return -EINVAL;
    }
    let full = [[0u32, 0, o.w as u32, o.h as u32]];
    let list: &[[u32; 4]] = if rects.is_empty() { &full } else { rects };
    // every rectangle in the program's memory before anything is copied
    for r in list.iter() {
        if let Some((x0, y0, x1, y1)) = clip(r, o.w, o.h) {
            let first = buf + y0 * stride + x0 * 4;
            let span = (y1 - y0 - 1) * stride + (x1 - x0) * 4;
            if !user_ok(first, span) {
                return -EFAULT;
            }
        }
    }
    let pitch = o.w * 4;
    let fi = rv(core::ptr::addr_of!(FRONT));
    let (front, back) = (buf_addr(fi), buf_addr(fi ^ 1));
    // the hidden buffer catches up with the frame on screen
    if !rv(core::ptr::addr_of!(BACK_VALID)) || rv(core::ptr::addr_of!(LAST_FULL)) {
        copy_rect(front, pitch, back, pitch, (0, 0, o.w, o.h));
    } else {
        let n = rv(core::ptr::addr_of!(LAST_N));
        for i in 0..n {
            let c = unsafe { core::ptr::read_volatile((core::ptr::addr_of!(LAST) as *const [u32; 4]).add(i)) };
            copy_rect(front, pitch, back, pitch, (c[0] as usize, c[1] as usize, c[2] as usize, c[3] as usize));
        }
    }
    // this frame's rectangles, remembered for the next catch-up
    let mut n = 0usize;
    for r in list.iter() {
        if let Some(c) = clip(r, o.w, o.h) {
            copy_rect(buf, stride, back, pitch, c);
            if n < MAX_RECTS {
                unsafe { core::ptr::write_volatile((core::ptr::addr_of_mut!(LAST) as *mut [u32; 4]).add(n), [c.0 as u32, c.1 as u32, c.2 as u32, c.3 as u32]) };
                n += 1;
            }
        }
    }
    wv(core::ptr::addr_of_mut!(LAST_N), n);
    wv(core::ptr::addr_of_mut!(LAST_FULL), rects.is_empty());
    // the program draws after all: its own page takes the monitor back from
    // the mirror that stood in for it
    // in front: the monitor shows the program's own page (not the panel's
    // view by choice, not HOM3OS's screens over it, not the PIN gate)
    let in_front = !following() && !rv(core::ptr::addr_of!(AWAY)) && !rv(core::ptr::addr_of!(COVERED));
    if rv(core::ptr::addr_of!(AUTO)) {
        wv(core::ptr::addr_of_mut!(AUTO), false);
        if in_front {
            show_program();
        }
    }
    // the flip at the monitor's next frame start; back once it has taken it.
    // Behind the PIN gate, or while HOM3OS's view is in front, the frame is
    // kept, not shown: the program's latest page comes up at once after.
    if in_front {
        let v = vop(o.vp);
        v.set_addr(&crate::vop2::ESMART0, back as u32);
        v.cfg_done();
        let mut k = 0;
        while !v.cfg_latched() && k < 10 {
            let _ = sched::block(crate::screen::vsync_chan_pub(), Some(5));
            k += 1;
        }
    }
    wv(core::ptr::addr_of_mut!(FRONT), fi ^ 1);
    wv(core::ptr::addr_of_mut!(BACK_VALID), true);
    let f = rv(core::ptr::addr_of!(FRAMES)) + 1;
    wv(core::ptr::addr_of_mut!(FRAMES), f);
    if f == 1 {
        crate::puts("    hdmi: the program's first frame is on the monitor (");
        crate::put_dec(o.w as u32);
        crate::puts("x");
        crate::put_dec(o.h as u32);
        crate::puts(") at ");
        crate::put_u64(crate::time::uptime_ms_raw());
        crate::puts(" ms from power-on\n");
        // on a board whose screen is the monitor this is the app's first
        // frame: its start is over, and what it asked of the card is the
        // list for the next one (on a board with a panel the panel's first
        // frame says so, screen.rs)
        if crate::board::panel().is_none() {
            crate::warm::first_frame();
        }
    }
    0
}

/// Once a second (main loop): a program that holds the monitor and has shown
/// nothing for 5 s is said once, since the monitor stays black meanwhile.
pub fn check_idle(now_ms: u64) {
    if !owned() || !out().ready || rv(core::ptr::addr_of!(FRAMES)) != 0 || rv(core::ptr::addr_of!(IDLE_SAID)) {
        return;
    }
    if now_ms.saturating_sub(rv(core::ptr::addr_of!(TAKEN_MS))) >= 5000 {
        wv(core::ptr::addr_of_mut!(IDLE_SAID), true);
        if !following() && !rv(core::ptr::addr_of!(COVERED)) && !rv(core::ptr::addr_of!(AWAY)) {
            mirror_on();
            wv(core::ptr::addr_of_mut!(AUTO), true);
        }
        crate::puts("    hdmi: the program holds the monitor but has shown nothing for 5 s: the monitor mirrors the panel until the program presents\n");
    }
}

/// The device's ioctls: SCREEN_INFO (no touch, no backlight) and SCREEN_PRESENT.
pub fn ioctl(req: u64, arg: u64) -> i64 {
    match req {
        SCREEN_INFO => {
            let o = out();
            let out_b = match user_mut(arg, 32) {
                Some(b) => b,
                None => return -EFAULT,
            };
            // the holder's view is current from here (ESTALE clears)
            wv(core::ptr::addr_of_mut!(SEEN), generation());
            let v: [u32; 8] = if o.ready {
                [o.w as u32, o.h as u32, (o.w * 4) as u32, FOURCC_XR24, o.refresh_mhz, 1, 0, 0]
            } else {
                [0, 0, 0, FOURCC_XR24, 0, 0, 0, 0]
            };
            for (i, x) in v.iter().enumerate() {
                out_b[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes());
            }
            0
        }
        SCREEN_PRESENT => {
            let a = match user_ref(arg, 24) {
                Some(b) => b,
                None => return -EFAULT,
            };
            let buf = u64::from_le_bytes([a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]]) as usize;
            let stride = u32::from_le_bytes([a[8], a[9], a[10], a[11]]) as usize;
            let n = u32::from_le_bytes([a[12], a[13], a[14], a[15]]) as usize;
            let rp = u64::from_le_bytes([a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23]]);
            if n > MAX_RECTS {
                return -EINVAL;
            }
            let mut rects = [[0u32; 4]; MAX_RECTS];
            if n > 0 {
                let r = match user_ref(rp, n * 16) {
                    Some(b) => b,
                    None => return -EFAULT,
                };
                for i in 0..n {
                    for k in 0..4 {
                        let off = i * 16 + k * 4;
                        rects[i][k] = u32::from_le_bytes([r[off], r[off + 1], r[off + 2], r[off + 3]]);
                    }
                }
            }
            present(buf, stride, &rects[..n])
        }
        SCREEN_MAIN => {
            if arg > 1 {
                return -EINVAL;
            }
            let was = main_showing();
            wv(core::ptr::addr_of_mut!(MAIN), arg == 1);
            if arg == 0 && rv(core::ptr::addr_of!(AWAY)) && !main_screen() {
                // the panel is its main screen again: HOM3OS's view leaves the monitor too
                wv(core::ptr::addr_of_mut!(AWAY), false);
                if owned() && out().ready && !following() && !rv(core::ptr::addr_of!(COVERED)) {
                    show_program();
                }
            }
            if main_showing() != was {
                crate::puts(if main_showing() {
                    "    hdmi: the monitor is the program's main screen (its mouse and keys)\n"
                } else {
                    "    hdmi: the panel is the program's main screen again\n"
                });
            }
            0
        }
        _ => -EINVAL,
    }
}
