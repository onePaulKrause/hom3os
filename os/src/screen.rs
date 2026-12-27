//! Screen, touch and vsync for programs:
//! 1. A program draws in its own cacheable memory; SCREEN_PRESENT copies only
//!    the changed rectangles onto the panel. (The panel framebuffer is mapped
//!    non-cacheable: blending against it would read every pixel from DRAM.)
//! 2. /dev/hom3/vsync: read() blocks until the next frame and returns
//!    {u64 frame count, u64 CLOCK_MONOTONIC ns}; poll/epoll report it readable
//!    once a frame has passed since that fd's last read. Source: the display
//!    controller's frame interrupt on video port 3 (the panel). If none comes,
//!    or it misbehaves, a timer at the panel rate takes over and SCREEN_INFO
//!    says so. Boot option `hom3os.vsync=off` skips the interrupt entirely.
//! 3. /dev/input/event0: Linux evdev multitouch protocol B in panel space
//!    (800 x 1280), 24-byte input_event records, the usual EVIOCG* queries.
//! 4. Opening /dev/hom3/screen takes the panel and touch from the shell;
//!    closing it, or the program ending (exit or crash), gives them back and
//!    the shell repaints. HDMI keeps showing the shell.
//! 5. sched_setaffinity / sched_getaffinity: syscall.rs + sched.rs.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::touch::Point;
use crate::{gic, mmio, net, sched, time};

const EPERM: i64 = 1;
const EINTR: i64 = 4;
const EAGAIN: i64 = 11;
const EFAULT: i64 = 14;
const EBUSY: i64 = 16;
const ENODEV: i64 = 19;
const EINVAL: i64 = 22;
const EMFILE: i64 = 24;

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}
fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

fn now_ns() -> u64 {
    let f = time::cntfrq().max(1) as u128;
    ((time::cntpct() as u128) * 1_000_000_000 / f) as u64
}

/// A user range the program may hand the kernel.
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

// ------------------------------------------------------------------ panel
static mut FB: usize = 0;
static mut PW: usize = 0;
static mut PH: usize = 0;
static mut PSTRIDE: usize = 0; // pixels

/// The panel's scanout framebuffer (set once the panel is up).
pub fn set_panel(fb: usize, w: usize, h: usize, stride_px: usize) {
    wv(core::ptr::addr_of_mut!(FB), fb);
    wv(core::ptr::addr_of_mut!(PW), w);
    wv(core::ptr::addr_of_mut!(PH), h);
    wv(core::ptr::addr_of_mut!(PSTRIDE), stride_px);
}

pub fn panel() -> (usize, usize, usize, usize) {
    (rv(core::ptr::addr_of!(FB)), rv(core::ptr::addr_of!(PW)), rv(core::ptr::addr_of!(PH)), rv(core::ptr::addr_of!(PSTRIDE)))
}

// -------------------------------------------------------------- ownership
static mut OWNED: bool = false;
static mut REFS: u32 = 0;
static mut REPAINT: bool = false;
static mut PRESENTS: u64 = 0;
static mut SUSPENDED: bool = false;
static mut PROG_BL: u32 = 0;

/// A program holds the panel and touch.
pub fn owned() -> bool {
    rv(core::ptr::addr_of!(OWNED))
}

// ---------------------------------------------------------------- the PIN gate
// Closed while the vault is locked (main.rs keeps it in step): no program
// shows, on the panel or on the monitor. A program that takes the panel
// meanwhile starts out of sight and goes on loading; the correct PIN shows it.
static mut GATE: bool = false;

pub fn gated() -> bool {
    rv(core::ptr::addr_of!(GATE))
}

pub fn set_gate(closed: bool) {
    let was = gated();
    wv(core::ptr::addr_of_mut!(GATE), closed);
    if closed && !was {
        if vm_shown() {
            hide_vm();
        }
        if showing() {
            suspend();
        }
        crate::hdmiout::cover();
    } else if !closed && was {
        crate::hdmiout::uncover();
        if suspended() && owned() {
            resume();
        }
    }
}

/// Open of /dev/hom3/screen: take the panel and touch from the shell.
pub fn claim() -> Result<(), i64> {
    if panel().0 == 0 {
        return Err(-ENODEV);
    }
    gic::critical(|| {
        if owned() {
            Err(-EBUSY)
        } else {
            wv(core::ptr::addr_of_mut!(OWNED), true);
            // behind the PIN gate a program starts out of sight (it goes on loading)
            wv(core::ptr::addr_of_mut!(SUSPENDED), gated());
            wv(core::ptr::addr_of_mut!(REFS), 1);
            wv(core::ptr::addr_of_mut!(BACK_VALID), false);
            touch_reset();
            Ok(())
        }
    })
}

/// dup() of the screen fd.
pub fn add_ref() {
    gic::critical(|| wv(core::ptr::addr_of_mut!(REFS), rv(core::ptr::addr_of!(REFS)) + 1));
}

/// close() of a screen fd; the last one gives the panel back.
pub fn drop_ref() {
    let last = gic::critical(|| {
        let r = rv(core::ptr::addr_of!(REFS));
        let n = r.saturating_sub(1);
        wv(core::ptr::addr_of_mut!(REFS), n);
        n == 0
    });
    if last {
        release();
    }
}

/// Give the panel and touch back to the shell (close, exit or crash).
pub fn release() {
    let was = gic::critical(|| {
        let was = owned();
        wv(core::ptr::addr_of_mut!(OWNED), false);
        wv(core::ptr::addr_of_mut!(SUSPENDED), false);
        wv(core::ptr::addr_of_mut!(REFS), 0);
        touch_reset();
        was
    });
    if was {
        if rv(core::ptr::addr_of!(FRONT_B)) {
            let (a, w, h, fstride) = panel();
            let b = rv(core::ptr::addr_of!(FB_B));
            copy_rect(b, fstride * 4, a, fstride * 4, (0, 0, w, h));
            point_at(a);
            wv(core::ptr::addr_of_mut!(FRONT_B), false);
        }
        wv(core::ptr::addr_of_mut!(BACK_VALID), false);
        if backlight() != crate::board::bl_level() {
            set_backlight(crate::board::bl_level());
        }
        wv(core::ptr::addr_of_mut!(REPAINT), true);
        sched::wake(touch_chan(), usize::MAX);
        sched::wake(net::io_chan(), usize::MAX);
    }
}

/// A program holds the panel but HOM3OS shows (the system gesture): its frames
/// go to the second buffer, touch goes to the shell.
pub fn suspended() -> bool {
    rv(core::ptr::addr_of!(SUSPENDED))
}

/// A program's frames are on the panel and touch goes to it.
pub fn showing() -> bool {
    owned() && !suspended()
}

/// A program's page is in front, on the panel or on its main screen, the
/// monitor (hdmiout.rs): the mouse's button and the keyboard's keys are its,
/// and HOM3OS's own screens take neither.
pub fn program_input() -> bool {
    showing() || crate::hdmiout::main_showing()
}

/// The system gesture: HOM3OS takes the panel back while the program keeps its
/// screen. The program's latest frame stays whole in the second buffer (copied
/// there first if it was on the first), its presents keep that buffer current,
/// and the shell draws in the first.
pub fn suspend() {
    wv(core::ptr::addr_of_mut!(AWAY), 1);
    if !showing() {
        return;
    }
    let (a, w, h, fstride) = panel();
    let b = rv(core::ptr::addr_of!(FB_B));
    cur_lock();
    cur_restore(front_buf(), fstride * 4);
    cur_unlock();
    gic::critical(|| {
        wv(core::ptr::addr_of_mut!(SUSPENDED), true);
        touch_reset();
    });
    if b != 0 {
        if !rv(core::ptr::addr_of!(FRONT_B)) {
            copy_rect(a, fstride * 4, b, fstride * 4, (0, 0, w, h));
        }
        point_at(a);
        wv(core::ptr::addr_of_mut!(FRONT_B), false);
    }
    wv(core::ptr::addr_of_mut!(PROG_BL), backlight());
    if backlight() != crate::board::bl_level() {
        set_backlight(crate::board::bl_level());
    }
    wv(core::ptr::addr_of_mut!(REPAINT), true);
    sched::wake(touch_chan(), usize::MAX);
    sched::wake(net::io_chan(), usize::MAX);
}

// -------------------------------------------------------------- the guest's screen
// hv.rs: the guest draws into a framebuffer of its own (the top of its RAM,
// a simple-framebuffer to its kernel). While its screen is up, the panel's
// window and the monitor's mirror point straight at that buffer: nothing is
// copied, the switch is one register write. HOM3OS's screens and the
// program's buffers stay as they were (the program keeps presenting into its
// hidden buffer, as while HOM3OS shows); a tap on the band brings HOM3OS's
// screens back, `vm screen` the guest's.
static mut VM_FB: usize = 0; // the guest's framebuffer while its screen is up, else 0
// What HOM3OS's screens were brought up from, for the swipe back: 0 nothing,
// 1 the program on the panel, 2 the guest's screen.
static mut AWAY: u8 = 0;

/// The swipe back from HOM3OS's screens: to the guest's screen if that is
/// what HOM3OS was brought up from and it still runs, else to the program if
/// it still owns the panel. True when something came back.
pub fn back() -> bool {
    match rv(core::ptr::addr_of!(AWAY)) {
        // the guest's own screen, when its kernel draws one (its console is on TERM
        // otherwise: then the swipe goes on to the program)
        2 if crate::hv::running() && crate::hv::has_screen() => {
            crate::hv::show_screen();
            true
        }
        _ if (suspended() && owned()) || crate::hdmiout::away() => {
            // the monitor first, where the program's main page is, then the panel
            crate::hdmiout::come_back();
            resume();
            crate::puts("screen: back to the app\n");
            true
        }
        _ if crate::hv::running() && crate::hv::has_screen() => {
            crate::hv::show_screen();
            true
        }
        _ => false,
    }
}

/// HOM3OS's screens up for HOM3 Linux's console (TERM): the program or the
/// guest's blank screen goes behind them.
pub fn show_console_for_guest() {
    if vm_shown() {
        hide_vm();
    } else if showing() {
        suspend();
    }
    wv(core::ptr::addr_of_mut!(REPAINT), true);
    sched::wake(touch_chan(), usize::MAX);
}

/// Something to swipe back to.
pub fn can_go_back() -> bool {
    (suspended() && owned()) || crate::hdmiout::away() || crate::hv::running()
}

pub fn vm_shown() -> bool {
    rv(core::ptr::addr_of!(VM_FB)) != 0
}

/// The guest's view is up but its screen has nothing to show yet (its boot
/// text, a blank console): the panel stays on HOM3OS's own buffer, which
/// carries HOM3's mark (ui::linux_splash, painted by the main loop), until
/// hv.rs says the guest has drawn its login (vm_ready).
static mut VM_SPLASH: bool = false;
static mut SPLASH_PAINT: bool = false;

/// The guest's view on the panel (and the monitor's mirror): its own screen
/// when `ready`, else HOM3's mark in its place. Either way touch, keys and
/// the mouse below the top band are the guest's, and the band is HOM3OS's.
pub fn show_vm(fb: usize, ready: bool) {
    if gated() {
        return; // behind the PIN gate nothing but the lock screen shows
    }
    if fb == 0 || panel().0 == 0 {
        return;
    }
    if showing() {
        suspend(); // the program keeps drawing into its hidden buffer
    }
    let (a, _, _, fstride) = panel();
    cur_lock();
    cur_restore(front_buf(), fstride * 4); // the cursor is the guest's business there
    wv(core::ptr::addr_of_mut!(VM_FB), fb);
    cur_unlock();
    if ready {
        wv(core::ptr::addr_of_mut!(VM_SPLASH), false);
        point_at(fb);
    } else {
        // HOM3OS's first buffer, where the main loop paints the mark next
        point_at(a);
        wv(core::ptr::addr_of_mut!(FRONT_B), false);
        wv(core::ptr::addr_of_mut!(VM_SPLASH), true);
        wv(core::ptr::addr_of_mut!(SPLASH_PAINT), true);
    }
}

/// The guest's view is up with HOM3's mark in place of its screen.
pub fn vm_splash() -> bool {
    vm_shown() && rv(core::ptr::addr_of!(VM_SPLASH))
}

/// The main loop paints the mark once per time the splash goes up.
pub fn splash_paint_take() -> bool {
    if rv(core::ptr::addr_of!(SPLASH_PAINT)) {
        wv(core::ptr::addr_of_mut!(SPLASH_PAINT), false);
        vm_splash()
    } else {
        false
    }
}

/// The guest has drawn its login: if its view is up behind the mark, the
/// panel goes to its own screen now.
pub fn vm_ready() {
    if vm_splash() {
        wv(core::ptr::addr_of_mut!(VM_SPLASH), false);
        point_at(rv(core::ptr::addr_of!(VM_FB)));
    }
}

/// HOM3OS's screens back on the panel (the program, if any, stays suspended:
/// tapping HOM3 returns to it).
pub fn hide_vm() {
    if !vm_shown() {
        return;
    }
    crate::vinput::release_all(); // nothing the guest holds stays held
    wv(core::ptr::addr_of_mut!(VM_SPLASH), false);
    wv(core::ptr::addr_of_mut!(SPLASH_PAINT), false);
    wv(core::ptr::addr_of_mut!(AWAY), 2);
    let (a, w, h, fstride) = panel();
    point_at(a);
    wv(core::ptr::addr_of_mut!(FRONT_B), false);
    wv(core::ptr::addr_of_mut!(VM_FB), 0);
    wv(core::ptr::addr_of_mut!(REPAINT), true);
    cur_lock();
    let f = front_buf();
    cur_restore(f, fstride * 4);
    cur_paint(f, fstride * 4, w, h);
    cur_unlock();
    sched::wake(touch_chan(), usize::MAX);
}

/// Back to the program: its latest frame at once, from the second buffer; its
/// next present brings the first buffer up to date before it lands.
pub fn resume() {
    if !suspended() || !owned() || gated() {
        return;
    }
    if vm_shown() {
        hide_vm();
    }
    let b = rv(core::ptr::addr_of!(FB_B));
    if b != 0 {
        point_at(b);
        wv(core::ptr::addr_of_mut!(FRONT_B), true);
        wv(core::ptr::addr_of_mut!(BACK_VALID), false);
    }
    {
        let (_, w, h, fstride) = panel();
        cur_lock();
        let f = front_buf();
        cur_restore(f, fstride * 4);
        cur_paint(f, fstride * 4, w, h);
        cur_unlock();
    }
    let bl = rv(core::ptr::addr_of!(PROG_BL));
    if bl != 0 && bl != backlight() {
        set_backlight(bl);
    }
    gic::critical(|| {
        touch_reset();
        wv(core::ptr::addr_of_mut!(SUSPENDED), false);
    });
    sched::wake(touch_chan(), usize::MAX);
    sched::wake(net::io_chan(), usize::MAX);
}

/// The shell should repaint everything (once, after a release).
pub fn take_repaint() -> bool {
    gic::critical(|| {
        let r = rv(core::ptr::addr_of!(REPAINT));
        wv(core::ptr::addr_of_mut!(REPAINT), false);
        r
    })
}

pub fn presents() -> u64 {
    rv(core::ptr::addr_of!(PRESENTS))
}

static mut LAST_PRESENT_MS: u64 = 0;
static mut REPORTS_AT_PRESENT: u64 = 0;

/// When the program last presented a frame (uptime ms; 0 = never).
pub fn last_present_ms() -> u64 {
    rv(core::ptr::addr_of!(LAST_PRESENT_MS))
}

/// Touch reports handed to the program since its last frame: taps that
/// drew nothing.
pub fn touches_since_present() -> u64 {
    touch_reports().saturating_sub(rv(core::ptr::addr_of!(REPORTS_AT_PRESENT)))
}

fn note_present() {
    if presents() == 0 {
        // the app's first frame on the panel: the end of the boot as seen
        crate::puts("    screen: the app's first frame on the panel at ");
        crate::put_u64(crate::time::uptime_ms_raw());
        crate::puts(" ms from power-on\n");
        crate::warm::first_frame(); // the start is over: what it asked of the card is the list for the next one
    }
    wv(core::ptr::addr_of_mut!(PRESENTS), presents() + 1);
    wv(core::ptr::addr_of_mut!(LAST_PRESENT_MS), crate::time::uptime_ms_raw());
    wv(core::ptr::addr_of_mut!(REPORTS_AT_PRESENT), touch_reports());
}

// ---------------------------------------------------------------- present
/// SCREEN_INFO = _IOR('H', 1, 32): {width, height, panel stride bytes,
/// format fourcc 'XR24', refresh mHz, vsync kind (0 none, 1 timer,
/// 2 display interrupt), touch contacts, backlight 0..255} as u32.
pub const SCREEN_INFO: u64 = 0x8020_4801;
/// SCREEN_PRESENT = _IOW('H', 2, 24): {u64 buffer, u32 stride bytes,
/// u32 rect count, u64 rects -> {u32 x, y, w, h}[count]}; count 0 = all.
pub const SCREEN_PRESENT: u64 = 0x4018_4802;
/// SCREEN_BACKLIGHT = _IOW('H', 3, 4): u32 level 0 (off) .. 255 (full).
pub const SCREEN_BACKLIGHT: u64 = 0x4004_4803;
/// The level last set; before the first, the board's at boot (board.rs).
static mut BACKLIGHT: u32 = NOT_SET;
const NOT_SET: u32 = u32::MAX;

/// The panel backlight, 0..=255 (PWM duty); the shell's level at boot.
pub fn backlight() -> u32 {
    match rv(core::ptr::addr_of!(BACKLIGHT)) {
        NOT_SET => crate::board::bl_level(),
        l => l,
    }
}

pub fn set_backlight(level: u32) {
    let l = level.min(255);
    // the board's panel backlight; a board with no panel wired has no pin to drive
    if let Some(pw) = crate::board::panel() {
        let _ = crate::rk3588::pwm_on(pw.pwm, 24_000_000, pw.pwm_period_ns, l, 255);
    }
    wv(core::ptr::addr_of_mut!(BACKLIGHT), l);
}
const FOURCC_XR24: u32 = 0x3432_5258;
const MAX_RECTS: usize = 64;

// ------------------------------------------------------------ present v2
// Two scanout buffers: the shell's (A, the panel framebuffer) and a second
// (B). A present fills the buffer that is not on screen and flips the
// panel's window to it at the next frame, so a program never writes into
// the buffer being scanned out. The previous present's rectangles are
// copied across first, so the hidden buffer always holds the frame on
// screen before this frame's rectangles land on it.
static mut FB_B: usize = 0;
static mut FRONT_B: bool = false;
static mut BACK_VALID: bool = false;
static mut LAST_N: usize = 0;
static mut LAST_FULL: bool = true;
static mut LAST: [[usize; 4]; MAX_RECTS] = [[0; 4]; MAX_RECTS];
static mut MIRROR_VP: usize = usize::MAX;

/// The second scanout buffer: `len` bytes at `fb`, used when it holds a
/// whole panel frame (otherwise presents copy into the live buffer).
pub fn set_back_buffer(fb: usize, len: usize) {
    let (a, _, h, stride) = panel();
    if a != 0 && fb != 0 && h * stride * 4 <= len {
        wv(core::ptr::addr_of_mut!(FB_B), fb);
    }
}

/// (shell's framebuffer, width, height, stride in pixels).
pub fn panel_info() -> (usize, usize, usize, usize) {
    panel()
}

/// The buffer the panel shows now.
pub fn front_addr() -> usize {
    let (a, _, _, _) = panel();
    if rv(core::ptr::addr_of!(FRONT_B)) {
        rv(core::ptr::addr_of!(FB_B))
    } else {
        a
    }
}

/// What the panel shows now: the guest's screen when it is up and has its
/// login drawn, else HOM3OS's front buffer (HOM3's mark while the guest
/// starts; the monitor's mirror takes it when it follows the panel).
pub fn panel_addr() -> usize {
    let v = rv(core::ptr::addr_of!(VM_FB));
    if v != 0 && !rv(core::ptr::addr_of!(VM_SPLASH)) {
        v
    } else {
        front_addr()
    }
}

/// HDMI mirror: the video port whose window follows the panel's buffer.
pub fn set_mirror(vp: Option<usize>) {
    wv(core::ptr::addr_of_mut!(MIRROR_VP), vp.unwrap_or(usize::MAX));
}

fn vop_of(vp: usize) -> crate::vop2::Vop {
    crate::vop2::Vop { base: crate::panel::VOP2_BASE, vp }
}

/// The panel's window (and the mirror's) on `addr` from the next frame.
fn point_at(addr: usize) {
    let pv = vop_of(crate::panel::VOP2_VP as usize);
    pv.set_addr(&crate::vop2::ESMART3, addr as u32);
    pv.cfg_done();
    let m = rv(core::ptr::addr_of!(MIRROR_VP));
    if m != usize::MAX {
        let hv = vop_of(m);
        hv.set_addr(&crate::vop2::ESMART0, addr as u32);
        hv.cfg_done();
    }
}

/// point_at, then wait (sleeping, not spinning) until the display
/// controller has latched it: from then on the old buffer is not read.
fn show_buffer(addr: usize) {
    point_at(addr);
    wait_latched(crate::panel::VOP2_VP as usize);
    let m = rv(core::ptr::addr_of!(MIRROR_VP));
    if m != usize::MAX {
        wait_latched(m);
    }
}

fn wait_latched(vp: usize) {
    let v = vop_of(vp);
    let mut n = 0;
    while !v.cfg_latched() && n < 10 {
        let _ = sched::block(vsync_chan(), Some(5));
        n += 1;
    }
}

/// A rectangle {x, y, w, h} clipped to the panel as (x0, y0, x1, y1).
fn clip(r: &[u32; 4], w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    let x0 = (r[0] as usize).min(w);
    let y0 = (r[1] as usize).min(h);
    let x1 = (r[0] as usize).saturating_add(r[2] as usize).min(w);
    let y1 = (r[1] as usize).saturating_add(r[3] as usize).min(h);
    if x1 <= x0 || y1 <= y0 {
        None
    } else {
        Some((x0, y0, x1, y1))
    }
}

/// Rows of a clipped rectangle from one buffer to another (strides in bytes).
fn copy_rect(src: usize, sstride: usize, dst: usize, dstride: usize, c: (usize, usize, usize, usize)) {
    let (x0, y0, x1, y1) = c;
    let cols = x1 - x0;
    for y in y0..y1 {
        let s = (src + y * sstride + x0 * 4) as *const u32;
        let d = (dst + y * dstride + x0 * 4) as *mut u32;
        unsafe { core::ptr::copy_nonoverlapping(s, d, cols) };
    }
}

/// The system band at the top of the panel (docs/OS-ABI.md): BAND_H px that
/// are HOM3OS's, with a handle drawn in them over whatever a program presents.
pub const BAND_H: usize = 24;
/// A finger or a mouse press that starts in the band and is dragged this far
/// down brings HOM3OS's screens (or, on them, goes back).
pub const BAND_SWIPE: u32 = 160;
// -------------------------------------------------------------- cursor
// A pointer for a USB mouse (usb.rs): a small green square, a dot at the
// panel's density, drawn into whichever buffer the panel scans, last, over
// the program's frame or HOM3OS's screens. A buffer never keeps it: the
// pixels under it are kept per buffer and put back before that buffer is
// painted into, copied from, or shown again. The HDMI mirror scans the same
// buffer, so the monitor shows it too. The sprite is one of a set (a
// theme's: the gamer theme gets a scope/FPS crosshair later); the mouse's
// position is the sprite's hotspot.
struct Sprite {
    w: usize,
    h: usize,
    hot: (usize, usize),
    rows: &'static [&'static [u8]], // 'g' green, '#' black, '.' white, ' ' clear
}
const CUR_MAX: usize = 24; // the largest sprite side
const CUR_DOT: Sprite = Sprite {
    w: 8,
    h: 8,
    hot: (4, 4),
    rows: &[
        b"gggggggg" as &[u8],
        b"gggggggg",
        b"gggggggg",
        b"gggggggg",
        b"gggggggg",
        b"gggggggg",
        b"gggggggg",
        b"gggggggg",
    ],
};
const CUR_GREEN: u32 = 0xFF2E_CC40;
const CUR_OUTLINE: u32 = 0xFF00_0000;
const CUR_FILL: u32 = 0xFFFF_FFFF;

fn sprite() -> &'static Sprite {
    &CUR_DOT
}

/// Where the cursor is drawn in one buffer, and what was under it.
struct Baked {
    buf: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    under: [u32; CUR_MAX * CUR_MAX],
}
const NO_BAKE: Baked = Baked { buf: 0, x: 0, y: 0, w: 0, h: 0, under: [0; CUR_MAX * CUR_MAX] };
static mut BAKED: [Baked; 2] = [NO_BAKE, NO_BAKE]; // the first buffer's, the second's
static mut CUR_X: i32 = 400;
static mut CUR_Y: i32 = 640;
static mut CUR_ON: bool = false;
static mut UI_PAINT: bool = false; // HOM3OS's screens are being painted: the move waits for the repaint
static CUR_LOCK: AtomicBool = AtomicBool::new(false);

fn cur_lock() {
    while CUR_LOCK.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
}

fn cur_unlock() {
    CUR_LOCK.store(false, Ordering::Release);
}

fn cur_slot(buf: usize) -> usize {
    if buf == rv(core::ptr::addr_of!(FB)) {
        0
    } else {
        1
    }
}

fn baked(buf: usize) -> &'static mut Baked {
    let k = cur_slot(buf);
    unsafe { &mut *core::ptr::addr_of_mut!(BAKED[k]) }
}

/// The buffer the panel scans now.
fn front_buf() -> usize {
    let b = rv(core::ptr::addr_of!(FB_B));
    if b != 0 && rv(core::ptr::addr_of!(FRONT_B)) {
        b
    } else {
        rv(core::ptr::addr_of!(FB))
    }
}

/// What was under the cursor goes back into `buf`, if it is drawn there.
fn cur_restore(buf: usize, pitch: usize) {
    let k = baked(buf);
    if k.buf != buf || k.w == 0 {
        return;
    }
    for r in 0..k.h {
        let d = (buf + (k.y + r) * pitch + k.x * 4) as *mut u32;
        for c in 0..k.w {
            unsafe { core::ptr::write_volatile(d.add(c), k.under[r * CUR_MAX + c]) };
        }
    }
    k.buf = 0;
}

/// What is under the cursor in `src` (where it is drawn), written into
/// `dst` at the same place: a copy of `src` comes out clean.
fn cur_restore_into(src: usize, dst: usize, pitch: usize) {
    let k = baked(src);
    if k.buf != src || k.w == 0 {
        return;
    }
    for r in 0..k.h {
        let d = (dst + (k.y + r) * pitch + k.x * 4) as *mut u32;
        for c in 0..k.w {
            unsafe { core::ptr::write_volatile(d.add(c), k.under[r * CUR_MAX + c]) };
        }
    }
}

/// The cursor into `buf`, keeping what was under it: the sprite placed so
/// its hotspot is at the mouse's position, clipped at every edge.
fn cur_paint(buf: usize, pitch: usize, w: usize, h: usize) {
    if buf == 0 || !rv(core::ptr::addr_of!(CUR_ON)) {
        return;
    }
    let sp = sprite();
    let ox = rv(core::ptr::addr_of!(CUR_X)) - sp.hot.0 as i32; // the sprite's top-left
    let oy = rv(core::ptr::addr_of!(CUR_Y)) - sp.hot.1 as i32;
    let sx0 = (-ox).max(0) as usize; // first sprite column/row on the panel
    let sy0 = (-oy).max(0) as usize;
    let x0 = ox.max(0) as usize;
    let y0 = oy.max(0) as usize;
    if sx0 >= sp.w || sy0 >= sp.h || x0 >= w || y0 >= h {
        return;
    }
    let cw = (sp.w - sx0).min(w - x0).min(CUR_MAX);
    let ch = (sp.h - sy0).min(h - y0).min(CUR_MAX);
    let k = baked(buf);
    for r in 0..ch {
        let d = (buf + (y0 + r) * pitch + x0 * 4) as *mut u32;
        let row = sp.rows[sy0 + r];
        for c in 0..cw {
            k.under[r * CUR_MAX + c] = unsafe { core::ptr::read_volatile(d.add(c)) };
            let v = match row[sx0 + c] {
                b'g' => CUR_GREEN,
                b'#' => CUR_OUTLINE,
                b'.' => CUR_FILL,
                _ => continue,
            };
            unsafe { core::ptr::write_volatile(d.add(c), v) };
        }
    }
    k.buf = buf;
    k.x = x0;
    k.y = y0;
    k.w = cw;
    k.h = ch;
}

/// usb.rs: the mouse moved (panel coordinates). Shown at once.
pub fn cursor_move(x: i32, y: i32) {
    if crate::board::VM {
        crate::virt::touched();
    }
    let (fb, w, h, fstride) = panel();
    if fb == 0 || vm_shown() {
        return;
    }
    cur_lock();
    wv(core::ptr::addr_of_mut!(CUR_X), x);
    wv(core::ptr::addr_of_mut!(CUR_Y), y);
    wv(core::ptr::addr_of_mut!(CUR_ON), true);
    if !rv(core::ptr::addr_of!(UI_PAINT)) {
        let f = front_buf();
        cur_restore(f, fstride * 4);
        cur_paint(f, fstride * 4, w, h);
    }
    cur_unlock();
}

/// usb.rs: no mouse any more.
pub fn cursor_hide() {
    let (fb, _, _, fstride) = panel();
    if fb == 0 {
        return;
    }
    cur_lock();
    wv(core::ptr::addr_of_mut!(CUR_ON), false);
    cur_restore(front_buf(), fstride * 4);
    cur_unlock();
}

/// ui.rs, before HOM3OS paints its screens: the cursor comes off the
/// buffer (it would be painted over, and what was under it would be stale).
pub fn cursor_lift() {
    let (fb, _, _, fstride) = panel();
    if fb == 0 {
        return;
    }
    cur_lock();
    wv(core::ptr::addr_of_mut!(UI_PAINT), true);
    cur_restore(front_buf(), fstride * 4);
    cur_unlock();
}

/// ui.rs, after the paint: the cursor back on top, at its latest position.
pub fn cursor_redraw() {
    if crate::board::VM {
        crate::virt::touched();
    }
    let (fb, w, h, fstride) = panel();
    if fb == 0 || vm_shown() {
        return;
    }
    cur_lock();
    wv(core::ptr::addr_of_mut!(UI_PAINT), false);
    let f = front_buf();
    cur_restore(f, fstride * 4);
    cur_paint(f, fstride * 4, w, h);
    cur_unlock();
}

/// After a flip: the buffer now on the panel shows the cursor where it is.
fn cur_sync(w: usize, h: usize, pitch: usize) {
    cur_lock();
    let f = front_buf();
    let k = baked(f);
    let sp = sprite();
    let at = ((rv(core::ptr::addr_of!(CUR_X)) - sp.hot.0 as i32).max(0) as usize, (rv(core::ptr::addr_of!(CUR_Y)) - sp.hot.1 as i32).max(0) as usize);
    if k.buf != f || (k.x, k.y) != at {
        cur_restore(f, pitch);
        cur_paint(f, pitch, w, h);
    }
    cur_unlock();
}

const HANDLE_W: usize = 120;
const HANDLE_Y0: usize = 9;
const HANDLE_Y1: usize = 15;
const HANDLE_COLOR: u32 = 0xFF9A_9A9A;

/// The band's handle into a scanout buffer (after a present touched the band).
fn draw_handle(dst: usize, dstride: usize, w: usize) {
    if w < HANDLE_W + 8 {
        return;
    }
    let x0 = (w - HANDLE_W) / 2;
    for y in HANDLE_Y0..HANDLE_Y1 {
        let inset = if y == HANDLE_Y0 || y == HANDLE_Y1 - 1 { 2 } else { 0 };
        let d = (dst + y * dstride + (x0 + inset) * 4) as *mut u32;
        for i in 0..HANDLE_W - 2 * inset {
            unsafe { core::ptr::write_volatile(d.add(i), HANDLE_COLOR) };
        }
    }
}

/// Does any clipped rectangle reach into the band?
fn touches_band(list: &[[u32; 4]], w: usize, h: usize) -> bool {
    list.iter().any(|r| matches!(clip(r, w, h), Some((_, y0, _, _)) if y0 < BAND_H))
}

/// Rectangles of the program's buffer onto the panel: into the hidden
/// buffer, then a flip at the next frame (returns once it has latched).
pub fn present(buf: usize, stride: usize, rects: &[[u32; 4]]) -> i64 {
    let (fb, w, h, fstride) = panel();
    if fb == 0 {
        return -ENODEV;
    }
    if !owned() {
        return -EPERM;
    }
    if buf == 0 || stride < 4 || stride % 4 != 0 {
        return -EINVAL;
    }
    let full = [[0u32, 0, w as u32, h as u32]];
    let list: &[[u32; 4]] = if rects.is_empty() { &full } else { rects };
    // every rectangle inside program memory before anything is copied
    for r in list.iter() {
        if let Some((x0, y0, x1, y1)) = clip(r, w, h) {
            let first = buf + y0 * stride + x0 * 4;
            let span = (y1 - y0 - 1) * stride + (x1 - x0) * 4;
            if !user_ok(first, span) {
                return -EFAULT;
            }
        }
    }
    if suspended() {
        // HOM3OS shows: keep the program's frame whole in the second buffer
        let fb_b = rv(core::ptr::addr_of!(FB_B));
        if fb_b != 0 {
            cur_lock();
            cur_restore(fb_b, fstride * 4);
            for r in list.iter() {
                if let Some(c) = clip(r, w, h) {
                    copy_rect(buf, stride, fb_b, fstride * 4, c);
                }
            }
            if touches_band(list, w, h) {
                draw_handle(fb_b, fstride * 4, w);
            }
            cur_unlock();
        }
        note_present();
        return 0;
    }
    let pitch = fstride * 4;
    let fb_b = rv(core::ptr::addr_of!(FB_B));
    if fb_b == 0 {
        // one scanout buffer: straight into it, the cursor last
        cur_lock();
        cur_restore(fb, pitch);
        for r in list.iter() {
            if let Some(c) = clip(r, w, h) {
                copy_rect(buf, stride, fb, pitch, c);
            }
        }
        if touches_band(list, w, h) {
            draw_handle(fb, pitch, w);
        }
        cur_paint(fb, pitch, w, h);
        cur_unlock();
    } else {
        let front_b = rv(core::ptr::addr_of!(FRONT_B));
        let (front, back) = if front_b { (fb_b, fb) } else { (fb, fb_b) };
        cur_lock();
        // the hidden buffer: any cursor left in it from its last turn goes,
        // then it catches up with the frame on screen (minus that frame's
        // cursor)
        cur_restore(back, pitch);
        if !rv(core::ptr::addr_of!(BACK_VALID)) || rv(core::ptr::addr_of!(LAST_FULL)) {
            copy_rect(front, pitch, back, pitch, (0, 0, w, h));
        } else {
            let n = rv(core::ptr::addr_of!(LAST_N));
            for i in 0..n {
                let c = unsafe { LAST[i] };
                copy_rect(front, pitch, back, pitch, (c[0], c[1], c[2], c[3]));
            }
        }
        cur_restore_into(front, back, pitch);
        // this frame's rectangles, remembered for the next catch-up
        let mut n = 0usize;
        for r in list.iter() {
            if let Some(c) = clip(r, w, h) {
                copy_rect(buf, stride, back, pitch, c);
                if n < MAX_RECTS {
                    unsafe { LAST[n] = [c.0, c.1, c.2, c.3] };
                    n += 1;
                }
            }
        }
        wv(core::ptr::addr_of_mut!(LAST_N), n);
        wv(core::ptr::addr_of_mut!(LAST_FULL), rects.is_empty());
        if touches_band(list, w, h) {
            draw_handle(back, pitch, w);
        }
        cur_paint(back, pitch, w, h);
        cur_unlock();
        show_buffer(back);
        wv(core::ptr::addr_of_mut!(FRONT_B), !front_b);
        wv(core::ptr::addr_of_mut!(BACK_VALID), true);
        cur_sync(w, h, pitch); // moved during the flip? drawn where it is now
    }
    note_present();
    0
}

/// ioctl on a /dev/hom3/screen fd.
pub fn screen_ioctl(req: u64, arg: u64) -> i64 {
    match req {
        SCREEN_INFO => {
            let out = match user_mut(arg, 32) {
                Some(b) => b,
                None => return -EFAULT,
            };
            let (_, w, h, fstride) = panel();
            if panel().0 != 0 {
                vsync_settle();
            }
            let v: [u32; 8] = [w as u32, h as u32, (fstride * 4) as u32, FOURCC_XR24, refresh_mhz(), vsync_kind(), crate::touch::MAX_CONTACTS as u32, backlight()];
            for (i, x) in v.iter().enumerate() {
                out[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes());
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
                        let o = i * 16 + k * 4;
                        rects[i][k] = u32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]);
                    }
                }
            }
            present(buf, stride, &rects[..n])
        }
        SCREEN_BACKLIGHT => {
            let a = match user_ref(arg, 4) {
                Some(b) => b,
                None => return -EFAULT,
            };
            if !owned() {
                return -EPERM;
            }
            let level = u32::from_le_bytes([a[0], a[1], a[2], a[3]]);
            if suspended() {
                wv(core::ptr::addr_of_mut!(PROG_BL), level); // applied when the program shows again
            } else {
                set_backlight(level);
            }
            0
        }
        _ => -EINVAL,
    }
}

// ------------------------------------------------------------------ vsync
// VOP2 video port 3 interrupt registers (RK3568_VP_INT_* in mainline
// rockchip_drm_vop2; vop2.rs uses the same layout): write-enable in the
// upper 16 bits. VP_INT_FS_FIELD is the frame start mainline uses for vblank.
const VP: usize = 3;
const VP_INT_EN: usize = 0x0A0 + VP * 0x10;
const VP_INT_CLR: usize = 0x0A4 + VP * 0x10;
const VP_INT_STATUS: usize = 0x0A8 + VP * 0x10;
const FS_FIELD: u32 = 1 << 5;

pub const VS_NONE: u32 = 0;
pub const VS_TIMER: u32 = 1;
pub const VS_HW: u32 = 2;
/// A frame of HOM3OS's own screen (panel.rs): 865 x 1327 pixel clocks at
/// 62.5 MHz = 18.366 ms, 54.45 Hz.
const DEFAULT_PERIOD_NS: u64 = (crate::panel::HTOTAL as u64 * crate::panel::VTOTAL as u64 * 1_000_000) / crate::panel::PCLK_KHZ as u64;

static mut VS_INTID: u32 = 0; // from the device tree; 0 = none
static mut VS_KIND: u32 = VS_NONE;
static mut VS_COUNT: u64 = 0;
static mut VS_TS: u64 = 0;
static mut VS_T0: u64 = 0;
static mut VS_PERIOD: u64 = DEFAULT_PERIOD_NS;
static mut VS_IRQS: u64 = 0; // interrupts taken (storm guard)
static mut VS_WINDOW: u64 = 0; // start of the storm-guard window (ns)

/// Boot: the display controller's interrupt from the device tree (None:
/// not found, or `hom3os.vsync=off`). Nothing is enabled until first use.
pub fn set_vsync_irq(intid: Option<u32>) {
    wv(core::ptr::addr_of_mut!(VS_INTID), intid.unwrap_or(0));
}

pub fn vsync_intid() -> u32 {
    rv(core::ptr::addr_of!(VS_INTID))
}

pub fn vsync_kind() -> u32 {
    rv(core::ptr::addr_of!(VS_KIND))
}

fn refresh_mhz() -> u32 {
    let p = rv(core::ptr::addr_of!(VS_PERIOD)).max(1);
    (1_000_000_000_000u64 / p) as u32
}

fn vs_reg(off: usize) -> usize {
    crate::panel::VOP2_BASE + off
}

/// First use of /dev/hom3/vsync: start the frame interrupt, or the timer.
fn vsync_start() {
    if vsync_kind() != VS_NONE {
        return;
    }
    let t = now_ns();
    wv(core::ptr::addr_of_mut!(VS_T0), t);
    wv(core::ptr::addr_of_mut!(VS_WINDOW), t);
    let id = vsync_intid();
    if id == 0 || panel().0 == 0 {
        // no display interrupt in the device tree (or hom3os.vsync=off)
        wv(core::ptr::addr_of_mut!(VS_KIND), VS_TIMER);
        return;
    }
    wv(core::ptr::addr_of_mut!(VS_KIND), VS_HW);
    mmio::wr(vs_reg(VP_INT_CLR), (FS_FIELD << 16) | FS_FIELD);
    mmio::wr(vs_reg(VP_INT_EN), (FS_FIELD << 16) | FS_FIELD);
    gic::enable_spi(id);
}

/// SCREEN_INFO's vsync field is the settled source: start vsync if a program asks
/// before opening /dev/hom3/vsync, then wait for the first frame interrupt (one
/// panel period, about 19 ms) or for the 250 ms fallback to the timer.
fn vsync_settle() {
    vsync_start();
    loop {
        if vsync_kind() != VS_HW || rv(core::ptr::addr_of!(VS_COUNT)) > 0 {
            return;
        }
        let waited = now_ns().saturating_sub(rv(core::ptr::addr_of!(VS_T0)));
        if waited > 250_000_000 {
            let _ = vsync_now(); // switches to the timer
            return;
        }
        let left_ms = (250_000_000 - waited) / 1_000_000 + 1;
        let _ = sched::block(vsync_chan(), Some(left_ms.min(20)));
    }
}

/// Stop the frame interrupt and use the timer from now on.
fn vsync_to_timer() {
    mmio::wr(vs_reg(VP_INT_EN), FS_FIELD << 16);
    gic::disable_spi(vsync_intid());
    let t = now_ns();
    // keep counting from where the interrupt left off
    let c = rv(core::ptr::addr_of!(VS_COUNT));
    let p = rv(core::ptr::addr_of!(VS_PERIOD));
    wv(core::ptr::addr_of_mut!(VS_T0), t.saturating_sub(c.saturating_mul(p)));
    wv(core::ptr::addr_of_mut!(VS_KIND), VS_TIMER);
}

/// The display controller's interrupt (gic.rs dispatch).
pub fn vsync_irq() {
    let st = mmio::rd(vs_reg(VP_INT_STATUS)) & 0xFFFF;
    mmio::wr(vs_reg(VP_INT_CLR), (st << 16) | st);
    let t = now_ns();
    // storm guard: a level interrupt that will not clear would hang the board
    let n = rv(core::ptr::addr_of!(VS_IRQS)) + 1;
    wv(core::ptr::addr_of_mut!(VS_IRQS), n);
    let w0 = rv(core::ptr::addr_of!(VS_WINDOW));
    if t.saturating_sub(w0) >= 100_000_000 {
        wv(core::ptr::addr_of_mut!(VS_WINDOW), t);
        wv(core::ptr::addr_of_mut!(VS_IRQS), 0);
    } else if n > 200 {
        vsync_to_timer(); // the display interrupt fired too often
        return;
    }
    if mmio::rd(vs_reg(VP_INT_STATUS)) & FS_FIELD != 0 {
        vsync_to_timer(); // the display interrupt would not clear
        return;
    }
    if st & FS_FIELD != 0 {
        let prev = rv(core::ptr::addr_of!(VS_TS));
        wv(core::ptr::addr_of_mut!(VS_COUNT), rv(core::ptr::addr_of!(VS_COUNT)) + 1);
        wv(core::ptr::addr_of_mut!(VS_TS), t);
        if prev != 0 {
            let d = t.saturating_sub(prev);
            if d > 5_000_000 && d < 50_000_000 {
                let p = rv(core::ptr::addr_of!(VS_PERIOD));
                wv(core::ptr::addr_of_mut!(VS_PERIOD), (p * 7 + d) / 8);
            }
        }
        sched::wake(vsync_chan(), usize::MAX);
        sched::wake(net::io_chan(), usize::MAX);
    }
}

/// The frame-interrupt wait channel, for the HDMI surface's presents.
pub fn vsync_chan_pub() -> u64 {
    vsync_chan()
}

fn vsync_chan() -> u64 {
    core::ptr::addr_of!(VS_COUNT) as u64
}

/// (frame count, its time in ns) right now.
fn vsync_now() -> (u64, u64) {
    let t = now_ns();
    if vsync_kind() == VS_HW {
        let c = rv(core::ptr::addr_of!(VS_COUNT));
        if c == 0 && t.saturating_sub(rv(core::ptr::addr_of!(VS_T0))) > 250_000_000 {
            vsync_to_timer(); // no frame interrupt within 250 ms
        } else {
            return (c, rv(core::ptr::addr_of!(VS_TS)));
        }
    }
    let t0 = rv(core::ptr::addr_of!(VS_T0));
    let p = rv(core::ptr::addr_of!(VS_PERIOD)).max(1);
    let c = t.saturating_sub(t0) / p;
    (c, t0 + c * p)
}

/// The shell's loop, timer mode: wake readers and epoll when a frame passed.
static mut TICK_SEEN: u64 = 0;
pub fn tick() {
    if vsync_kind() != VS_TIMER {
        return;
    }
    let (c, _) = vsync_now();
    if c != rv(core::ptr::addr_of!(TICK_SEEN)) {
        wv(core::ptr::addr_of_mut!(TICK_SEEN), c);
        sched::wake(vsync_chan(), usize::MAX);
        sched::wake(net::io_chan(), usize::MAX);
    }
}

// per-fd "last frame read" (an fd and its dups share a slot)
const VS_SLOTS: usize = 16;
static mut VS_LAST: [u64; VS_SLOTS] = [0; VS_SLOTS];
static mut VS_REF: [u32; VS_SLOTS] = [0; VS_SLOTS];

/// open() of /dev/hom3/vsync.
pub fn vsync_open() -> Result<usize, i64> {
    vsync_start();
    let c = vsync_now().0;
    gic::critical(|| {
        for i in 0..VS_SLOTS {
            if unsafe { VS_REF[i] } == 0 {
                unsafe {
                    VS_REF[i] = 1;
                    VS_LAST[i] = c;
                }
                return Ok(i);
            }
        }
        Err(-EMFILE)
    })
}

pub fn vsync_ref(i: usize) {
    if i < VS_SLOTS {
        gic::critical(|| unsafe { VS_REF[i] += 1 });
    }
}

pub fn vsync_unref(i: usize) {
    if i < VS_SLOTS {
        gic::critical(|| unsafe { VS_REF[i] = VS_REF[i].saturating_sub(1) });
    }
}

pub fn vsync_ready(i: usize) -> bool {
    i < VS_SLOTS && vsync_now().0 > unsafe { VS_LAST[i] }
}

/// read() of /dev/hom3/vsync: 16 bytes {count, monotonic ns}.
pub fn vsync_read(i: usize, out: &mut [u8], nonblock: bool) -> i64 {
    if i >= VS_SLOTS || out.len() < 16 {
        return -EINVAL;
    }
    loop {
        let (c, ts) = vsync_now();
        if c > unsafe { VS_LAST[i] } {
            unsafe { VS_LAST[i] = c };
            out[..8].copy_from_slice(&c.to_le_bytes());
            out[8..16].copy_from_slice(&ts.to_le_bytes());
            return 16;
        }
        if nonblock {
            return -EAGAIN;
        }
        if crate::proc::exiting() {
            return -EINTR;
        }
        let wait_ms = if vsync_kind() == VS_TIMER {
            let p = rv(core::ptr::addr_of!(VS_PERIOD)).max(1);
            let t0 = rv(core::ptr::addr_of!(VS_T0));
            let next = t0 + (c + 1) * p;
            (next.saturating_sub(now_ns()) + 999_999) / 1_000_000
        } else {
            50
        };
        let _ = sched::block(vsync_chan(), Some(wait_ms.max(1)));
    }
}

// ------------------------------------------------------------------ touch
// evdev multitouch protocol B (Documentation/input/multi-touch-protocol.rst)
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const BTN_TOUCH: u16 = 0x14A;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_MT_SLOT: u16 = 0x2F;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;
const NC: usize = crate::touch::MAX_CONTACTS;
const QN: usize = 1024;

static mut Q: [[u8; 24]; QN] = [[0; 24]; QN];
static mut QH: usize = 0; // next to read
static mut QT: usize = 0; // next to write
static mut ACT: [bool; NC] = [false; NC];
static mut PX: [i32; NC] = [0; NC];
static mut PY: [i32; NC] = [0; NC];
static mut TID: [i32; NC] = [-1; NC];
static mut CUR: i32 = -1;
static mut NEXT_TID: i32 = 1;
static mut BTN: bool = false;
static mut STX: i32 = -1;
static mut STY: i32 = -1;
static mut CLOCK_MONO: bool = false;
static mut REPORTS: u64 = 0;

fn touch_chan() -> u64 {
    core::ptr::addr_of!(Q) as u64
}

fn touch_reset() {
    unsafe {
        QH = 0;
        QT = 0;
        ACT = [false; NC];
        TID = [-1; NC];
        CUR = -1;
        BTN = false;
        STX = -1;
        STY = -1;
        CLOCK_MONO = false;
    }
}

pub fn touch_reports() -> u64 {
    rv(core::ptr::addr_of!(REPORTS))
}

fn stamp() -> (i64, i64) {
    let mut ns = now_ns();
    if !rv(core::ptr::addr_of!(CLOCK_MONO)) {
        let w = crate::rtc::wall_offset();
        ns = ns.saturating_add(w.saturating_mul(1_000_000_000));
    }
    ((ns / 1_000_000_000) as i64, ((ns % 1_000_000_000) / 1000) as i64)
}

/// Queue one event (interrupts masked by the caller).
fn push(ts: (i64, i64), ty: u16, code: u16, value: i32) {
    unsafe {
        let next = (QT + 1) % QN;
        if next == QH {
            // full: drop everything queued and tell the reader to resync
            QH = 0;
            QT = 0;
            write_ev(ts, EV_SYN, SYN_DROPPED, 0);
            return;
        }
        write_ev(ts, ty, code, value);
    }
}

unsafe fn write_ev(ts: (i64, i64), ty: u16, code: u16, value: i32) {
    let e = &mut *(core::ptr::addr_of_mut!(Q) as *mut [u8; 24]).add(QT);
    e[0..8].copy_from_slice(&ts.0.to_le_bytes());
    e[8..16].copy_from_slice(&ts.1.to_le_bytes());
    e[16..18].copy_from_slice(&ty.to_le_bytes());
    e[18..20].copy_from_slice(&code.to_le_bytes());
    e[20..24].copy_from_slice(&value.to_le_bytes());
    QT = (QT + 1) % QN;
}

unsafe fn slot(ts: (i64, i64), s: usize) {
    if CUR != s as i32 {
        push(ts, EV_ABS, ABS_MT_SLOT, s as i32);
        CUR = s as i32;
    }
}

/// The shell's loop hands every touch report here while a program holds the
/// screen: all current contacts (an empty slice = every finger lifted).
pub fn touch_report(pts: &[Point]) {
    if !program_input() {
        return;
    }
    let ts = stamp();
    let mut now_act = [false; NC];
    let mut nx = [0i32; NC];
    let mut ny = [0i32; NC];
    for p in pts.iter() {
        let s = (p.id as usize) % NC;
        now_act[s] = true;
        nx[s] = p.x as i32;
        ny[s] = p.y as i32;
    }
    let changed = gic::critical(|| unsafe {
        let mut changed = false;
        for s in 0..NC {
            if now_act[s] && !ACT[s] {
                slot(ts, s);
                TID[s] = NEXT_TID;
                NEXT_TID = (NEXT_TID + 1) & 0xFFFF;
                push(ts, EV_ABS, ABS_MT_TRACKING_ID, TID[s]);
                push(ts, EV_ABS, ABS_MT_POSITION_X, nx[s]);
                push(ts, EV_ABS, ABS_MT_POSITION_Y, ny[s]);
                PX[s] = nx[s];
                PY[s] = ny[s];
                ACT[s] = true;
                changed = true;
            } else if now_act[s] && (nx[s] != PX[s] || ny[s] != PY[s]) {
                slot(ts, s);
                if nx[s] != PX[s] {
                    push(ts, EV_ABS, ABS_MT_POSITION_X, nx[s]);
                    PX[s] = nx[s];
                }
                if ny[s] != PY[s] {
                    push(ts, EV_ABS, ABS_MT_POSITION_Y, ny[s]);
                    PY[s] = ny[s];
                }
                changed = true;
            } else if !now_act[s] && ACT[s] {
                slot(ts, s);
                push(ts, EV_ABS, ABS_MT_TRACKING_ID, -1);
                TID[s] = -1;
                ACT[s] = false;
                changed = true;
            }
        }
        let any = now_act.iter().any(|&a| a);
        if any != BTN {
            push(ts, EV_KEY, BTN_TOUCH, any as i32);
            BTN = any;
            changed = true;
        }
        // single-touch emulation: the lowest active slot
        if let Some(s0) = (0..NC).find(|&s| ACT[s]) {
            if PX[s0] != STX {
                push(ts, EV_ABS, ABS_X, PX[s0]);
                STX = PX[s0];
                changed = true;
            }
            if PY[s0] != STY {
                push(ts, EV_ABS, ABS_Y, PY[s0]);
                STY = PY[s0];
                changed = true;
            }
        }
        if changed {
            push(ts, EV_SYN, SYN_REPORT, 0);
        }
        changed
    });
    if changed {
        wv(core::ptr::addr_of_mut!(REPORTS), touch_reports() + 1);
        sched::wake(touch_chan(), usize::MAX);
        sched::wake(net::io_chan(), usize::MAX);
    }
}

/// A key from a USB keyboard for the program on the screen: EV_KEY with the
/// Linux key code, then a report, like the touch events.
static mut KEY_SEEN: bool = false;

pub fn key_report(code: u16, down: bool) {
    if vm_shown() {
        crate::vinput::key(code, down); // the guest's screen is up: its keyboard
        return;
    }
    if !program_input() {
        return;
    }
    // once a boot: the fact that keyboard keys reach the program
    if code < 0x100 && !rv(core::ptr::addr_of!(KEY_SEEN)) {
        wv(core::ptr::addr_of_mut!(KEY_SEEN), true);
        crate::puts("    usb: keyboard keys reach the program on /dev/input/event0 (first: code ");
        crate::put_dec(code as u32);
        crate::puts(")\n");
    }
    let ts = stamp();
    gic::critical(|| {
        push(ts, EV_KEY, code, if down { 1 } else { 0 });
        push(ts, EV_SYN, SYN_REPORT, 0);
    });
    wv(core::ptr::addr_of_mut!(REPORTS), touch_reports() + 1);
    sched::wake(touch_chan(), usize::MAX);
    sched::wake(net::io_chan(), usize::MAX);
}

pub fn touch_pending() -> bool {
    gic::critical(|| unsafe { QH != QT })
}

/// read() of /dev/input/event0: whole 24-byte events.
pub fn touch_read(out: &mut [u8], nonblock: bool) -> i64 {
    let max = out.len() / 24;
    if max == 0 {
        return -EINVAL;
    }
    loop {
        let n = gic::critical(|| unsafe {
            let mut n = 0;
            while n < max && QH != QT {
                let src = &*(core::ptr::addr_of!(Q) as *const [u8; 24]).add(QH);
                out[n * 24..n * 24 + 24].copy_from_slice(src);
                QH = (QH + 1) % QN;
                n += 1;
            }
            n
        });
        if n > 0 {
            return (n * 24) as i64;
        }
        if nonblock {
            return -EAGAIN;
        }
        if crate::proc::exiting() {
            return -EINTR;
        }
        let _ = sched::block(touch_chan(), Some(100));
    }
}

fn set_bit(b: &mut [u8], bit: usize) {
    if bit / 8 < b.len() {
        b[bit / 8] |= 1 << (bit % 8);
    }
}

/// ioctl on /dev/input/event0 (the EVIOC* set engines and libinput use).
pub fn evdev_ioctl(req: u64, arg: u64) -> i64 {
    let dir = (req >> 30) & 3;
    let size = ((req >> 16) & 0x3FFF) as usize;
    let ty = (req >> 8) & 0xFF;
    let nr = req & 0xFF;
    if ty != b'E' as u64 {
        return -EINVAL;
    }
    // writes from the program: EVIOCGRAB, EVIOCSCLOCKID
    if dir == 1 {
        let v = match user_ref(arg, 4) {
            Some(b) => i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            None => return -EFAULT,
        };
        return match nr {
            0x90 => 0, // EVIOCGRAB: the screen holder has touch to itself already
            0xA0 => {
                // EVIOCSCLOCKID: 0 REALTIME, 1 MONOTONIC, 7 BOOTTIME (same as monotonic here)
                match v {
                    0 => wv(core::ptr::addr_of_mut!(CLOCK_MONO), false),
                    1 | 7 => wv(core::ptr::addr_of_mut!(CLOCK_MONO), true),
                    _ => return -EINVAL,
                }
                0
            }
            _ => -EINVAL,
        };
    }
    if dir != 2 || size == 0 {
        return -EINVAL;
    }
    let out = match user_mut(arg, size) {
        Some(b) => b,
        None => return -EFAULT,
    };
    // EVIOCGMTSLOTS: the caller wrote the wanted code at the start
    let mt_code = if size >= 4 { u32::from_le_bytes([out[0], out[1], out[2], out[3]]) } else { 0 };
    for x in out.iter_mut() {
        *x = 0;
    }
    match nr {
        0x01 => {
            // EVIOCGVERSION
            if size < 4 {
                return -EINVAL;
            }
            out[..4].copy_from_slice(&0x0001_0001i32.to_le_bytes());
            0
        }
        0x02 => {
            // EVIOCGID: bustype I2C, vendor Goodix, product 9271
            if size < 8 {
                return -EINVAL;
            }
            let id: [u16; 4] = [0x18, 0x0416, 0x9271, 0x0100];
            for (i, v) in id.iter().enumerate() {
                out[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
            }
            0
        }
        0x06 => {
            // EVIOCGNAME
            let name = b"HOM3OS touch (Goodix GT9271)";
            let k = name.len().min(size.saturating_sub(1));
            out[..k].copy_from_slice(&name[..k]);
            (k + 1) as i64
        }
        0x07 | 0x08 => -2, // EVIOCGPHYS / EVIOCGUNIQ: none (ENOENT)
        0x09 => {
            // EVIOCGPROP: INPUT_PROP_DIRECT (a touchscreen)
            set_bit(out, 1);
            size.min(8) as i64
        }
        0x18 => {
            // EVIOCGKEY: BTN_TOUCH while a finger is down
            if rv(core::ptr::addr_of!(BTN)) {
                set_bit(out, BTN_TOUCH as usize);
            }
            size.min(96) as i64
        }
        0x19 | 0x1B | 0x1C => size.min(8) as i64, // LEDs, sounds, switches: none
        0x0A => {
            // EVIOCGMTSLOTS: {u32 code, i32 values[]}
            if size < 4 {
                return -EINVAL;
            }
            out[..4].copy_from_slice(&mt_code.to_le_bytes());
            let code = mt_code as u16;
            let n = ((size - 4) / 4).min(NC);
            for s in 0..n {
                let v = gic::critical(|| unsafe {
                    match code {
                        ABS_MT_TRACKING_ID => TID[s],
                        ABS_MT_POSITION_X => if ACT[s] { PX[s] } else { 0 },
                        ABS_MT_POSITION_Y => if ACT[s] { PY[s] } else { 0 },
                        _ => 0,
                    }
                });
                out[4 + s * 4..8 + s * 4].copy_from_slice(&v.to_le_bytes());
            }
            0
        }
        0x20..=0x3F => {
            // EVIOCGBIT(ev, len)
            match nr - 0x20 {
                0 => {
                    set_bit(out, EV_SYN as usize);
                    set_bit(out, EV_KEY as usize);
                    set_bit(out, EV_ABS as usize);
                }
                1 => {
                    set_bit(out, BTN_TOUCH as usize);
                    // a USB keyboard's keys come through this device too
                    crate::usb::for_each_key_code(&mut |c| set_bit(out, c as usize));
                }
                3 => {
                    for c in [ABS_X, ABS_Y, ABS_MT_SLOT, ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_TRACKING_ID].iter() {
                        set_bit(out, *c as usize);
                    }
                }
                _ => {}
            }
            size as i64
        }
        0x40..=0x7F => {
            // EVIOCGABS(abs): {value, minimum, maximum, fuzz, flat, resolution}
            if size < 24 {
                return -EINVAL;
            }
            let (pw, ph) = (rv(core::ptr::addr_of!(PW)).max(1) as i32, rv(core::ptr::addr_of!(PH)).max(1) as i32);
            let code = (nr - 0x40) as u16;
            let (min, max, val) = match code {
                ABS_X | ABS_MT_POSITION_X => (0, pw - 1, rv(core::ptr::addr_of!(STX)).max(0)),
                ABS_Y | ABS_MT_POSITION_Y => (0, ph - 1, rv(core::ptr::addr_of!(STY)).max(0)),
                ABS_MT_SLOT => (0, NC as i32 - 1, rv(core::ptr::addr_of!(CUR)).max(0)),
                ABS_MT_TRACKING_ID => (0, 0xFFFF, 0),
                _ => return -EINVAL,
            };
            let v: [i32; 6] = [val, min, max, 0, 0, 0];
            for (i, x) in v.iter().enumerate() {
                out[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes());
            }
            0
        }
        _ => -EINVAL,
    }
}
