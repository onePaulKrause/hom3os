//! The RGA2 2D block for programs: /dev/hom3/rga.
//!
//! Programs submit synchronous batches of FILL, COPY, BLEND and SCALE on
//! XRGB8888 / premultiplied ARGB8888 buffers, as plain pointers into program
//! memory (HOM3OS is one identity-mapped address space, so a program's buffer
//! is contiguous physical memory). The kernel validates every operation of a
//! batch before running any, cleans the caches around each hardware job, and
//! reports the first operation that cannot be done by its index.
//!
//! Nothing is promised that the hardware did not prove at boot: the self-test
//! runs each operation on scratch buffers with known pixels and compares the
//! result with a software model; RGA_INFO advertises only what matched (and
//! for BLEND, the register encoding that matched is the one used). A wrong
//! guess about the hardware therefore costs the engine nothing: it keeps its
//! CPU path for that operation. /dev/hom3/rga exists only when the block is
//! usable at all.
//!
//! Where the facts come from: the register map, the command buffer, the start
//! sequence, the scaling factors and the formats are the hardware's, looked up
//! in Linux's driver for this block (rga-hw.h, rga-hw.c). DRM's XRGB8888 is the
//! hardware's XBGR8888 with red and blue swapped, ARGB8888 its ABGR8888 with
//! the swap. The RGA2 is at 0xFDB8_0000, in the VDPU power domain.

use crate::mmio::{rd, wr};
use crate::rk3588 as soc;
use crate::{proc, put_dec, put_hex, puts, sched, smp, time};

pub const BASE: usize = 0xFDB8_0000;
const SYS_CTRL: usize = 0x000;
const CMD_CTRL: usize = 0x004;
const CMD_BASE: usize = 0x008;
const INT: usize = 0x010;
const VERSION: usize = 0x028;
// the command buffer mirrors registers 0x100..0x17C: word index = (reg - 0x100) / 4
const W_MODE_CTRL: usize = 0;
const W_SRC_INFO: usize = 1;
const W_SRC_BASE: usize = 2;
const W_SRC1_BASE: usize = 5;
const W_SRC_VIR: usize = 6;
const W_SRC_ACT: usize = 7;
const W_SRC_X_FACTOR: usize = 8;
const W_SRC_Y_FACTOR: usize = 9;
const W_SRC_FG_COLOR: usize = 11;
const W_DST_INFO: usize = 14;
const W_DST_BASE: usize = 15;
const W_DST_VIR: usize = 18;
const W_DST_ACT: usize = 19;
const W_ALPHA_CTRL0: usize = 20;
const W_ALPHA_CTRL1: usize = 21;
const W_MMU_CTRL1: usize = 27;
const RENDER_BITBLT: u32 = 0;
const RENDER_FILL: u32 = 2;
const BITBLT_SRC_SRC1_TO_DST: u32 = 1;
const HW_ABGR8888: u32 = 0;
const HW_XBGR8888: u32 = 1;
const SWAP_RB: u32 = 1;
const HSCL_DOWN: u32 = 1;
const HSCL_UP: u32 = 2;
const INT_ALL_CMD_DONE: u32 = 1 << 2;

// the engine's interface
pub const RGA_INFO: u64 = 0x8020_5201; // _IOR('R', 1, 32)
pub const RGA_RUN: u64 = 0x4010_5202; // _IOW('R', 2, 16)
pub const OP_FILL: u32 = 1;
pub const OP_COPY: u32 = 2;
pub const OP_BLEND: u32 = 3;
pub const OP_SCALE: u32 = 4;
pub const OP_MASK: u32 = 5;
pub const FMT_XRGB: u32 = 1;
pub const FMT_ARGB: u32 = 2;
pub const FLAG_CLIP: u32 = 1;
pub const MAX_OPS: u32 = 64;
pub const MAX_DIM: u32 = 8192;
pub const INFO_SCALE_BLENDS: u32 = 1; // flags bit 0: SCALE of an ARGB source blends it
pub const INFO_X_PRESERVED: u32 = 2; // flags bit 1: COPY keeps the X byte of XRGB8888 (else it is rewritten)
// RGA_INFO's op and format bits are 1 << code (COPY = bit 2, XRGB8888 = bit 1; bit 0 unused)

const EINVAL: i64 = -22;
const EFAULT: i64 = -14;

#[repr(C, align(64))]
struct CmdBuf([u32; 32]);
static mut CMD: CmdBuf = CmdBuf([0; 32]);

static mut INFO: [u32; 8] = [0; 8];
static mut AVAILABLE: bool = false;
static mut BLEND_CFG: [u32; 2] = [0; 2];
/// FILL: which register byte lands in each pixel byte (B, G, R, X), learned at boot.
static mut FILL_MAP: [u8; 4] = [0; 4];
static BUSY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The thread that holds the block (usize::MAX: none). A program's thread can
/// sleep while it holds it (run() pauses after 3000 looks); one ended there by
/// its program's end is never woken: force_unlock frees the block from such an
/// owner.
static OWNER: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(usize::MAX);

// ---- the block's lock (to "end lock")
/// One batch at a time on the block. A thread of an ended program that comes
/// here to wait ends instead: its batch would read and write memory that is
/// no longer its program's.
fn lock() {
    let me = sched::current();
    while BUSY.compare_exchange(false, true, core::sync::atomic::Ordering::Acquire, core::sync::atomic::Ordering::Relaxed).is_err() {
        if sched::ended(me) {
            sched::exit_user_thread();
        }
        sched::pause();
    }
    OWNER.store(me, core::sync::atomic::Ordering::Release);
}

fn unlock() {
    OWNER.store(usize::MAX, core::sync::atomic::Ordering::Release);
    BUSY.store(false, core::sync::atomic::Ordering::Release);
}

/// At a program's end and before the next one starts (proc.rs): the block let
/// go of when its holder is a thread of the ended program that stands on no
/// core (it will never run again). A holder still running lets go itself.
pub fn force_unlock() {
    let o = OWNER.load(core::sync::atomic::Ordering::Acquire);
    if o != usize::MAX && sched::ended_and_off(o) {
        crate::gic::critical(|| {
            if OWNER.load(core::sync::atomic::Ordering::Acquire) == o && BUSY.load(core::sync::atomic::Ordering::Acquire) {
                unlock();
            }
        });
    }
}
// ---- end lock

const TEST_W: usize = 32;
const TEST_H: usize = 32;
#[repr(C, align(64))]
struct Scratch([u32; TEST_W * TEST_H]);
static mut TSRC: Scratch = Scratch([0; TEST_W * TEST_H]);
static mut TDST: Scratch = Scratch([0; TEST_W * TEST_H]);

fn info() -> [u32; 8] {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(INFO)) }
}

pub fn available() -> bool {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(AVAILABLE)) }
}

/// One operation as the engine sends it: its struct's fields as declared,
/// which lay out to 80 bytes with natural alignment (u64 at 8 and 40, color
/// at 72, reserved at 76), little endian.
pub const RECORD: usize = 80;
#[derive(Clone, Copy)]
pub struct Op {
    pub op: u32,
    pub flags: u32,
    pub dst: u64,
    pub dst_stride: u32,
    pub dst_fmt: u32,
    pub dx: i32,
    pub dy: i32,
    pub dw: i32,
    pub dh: i32,
    pub src: u64,
    pub src_stride: u32,
    pub src_fmt: u32,
    pub sx: i32,
    pub sy: i32,
    pub sw: i32,
    pub sh: i32,
    pub color: u32,
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

pub fn op_from(b: &[u8]) -> Op {
    let le64 = |o: usize| le32(b, o) as u64 | ((le32(b, o + 4) as u64) << 32);
    Op {
        op: le32(b, 0),
        flags: le32(b, 4),
        dst: le64(8),
        dst_stride: le32(b, 16),
        dst_fmt: le32(b, 20),
        dx: le32(b, 24) as i32,
        dy: le32(b, 28) as i32,
        dw: le32(b, 32) as i32,
        dh: le32(b, 36) as i32,
        src: le64(40),
        src_stride: le32(b, 48),
        src_fmt: le32(b, 52),
        sx: le32(b, 56) as i32,
        sy: le32(b, 60) as i32,
        sw: le32(b, 64) as i32,
        sh: le32(b, 68) as i32,
        color: le32(b, 72),
    }
}

/// A rectangle of pixels in a buffer.
#[derive(Clone, Copy)]
struct Rect {
    base: usize,
    stride: usize,
    fmt: u32,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Rect {
    fn addr(&self) -> usize {
        self.base + self.y * self.stride + self.x * 4
    }
    /// The bytes the rectangle's rows span (first row start to last row end).
    fn span(&self) -> (usize, usize) {
        (self.addr(), (self.h - 1) * self.stride + self.w * 4)
    }
    fn px(&self, x: usize, y: usize) -> usize {
        self.base + (self.y + y) * self.stride + (self.x + x) * 4
    }
}

fn hw_fmt(f: u32) -> Option<(u32, u32)> {
    match f {
        FMT_XRGB => Some((HW_XBGR8888, SWAP_RB)),
        FMT_ARGB => Some((HW_ABGR8888, SWAP_RB)),
        _ => None,
    }
}

fn scaling(src: u32, dst: u32) -> u32 {
    if src > dst {
        (dst << 16) / src
    } else {
        (src << 16) / dst
    }
}

/// The command words for a bitblt: `s` to `d`, scaled if their sizes differ,
/// blended onto `d` with `blend` = (ALPHA_CTRL0, ALPHA_CTRL1) when given.
fn cmd_bitblt(s: &Rect, d: &Rect, blend: Option<[u32; 2]>) -> [u32; 32] {
    let mut c = [0u32; 32];
    let (sf, ss) = hw_fmt(s.fmt).unwrap_or((HW_XBGR8888, SWAP_RB));
    let (df, ds) = hw_fmt(d.fmt).unwrap_or((HW_XBGR8888, SWAP_RB));
    let (mut hscl, mut xf, mut vscl, mut yf) = (0u32, 0u32, 0u32, 0u32);
    let (sw, sh, dw, dh) = (s.w as u32, s.h as u32, d.w as u32, d.h as u32);
    if sw > dw {
        hscl = HSCL_DOWN;
        xf = scaling(sw, dw) + 1;
    } else if sw < dw {
        hscl = HSCL_UP;
        xf = scaling(sw - 1, dw - 1) << 16;
    }
    if sh > dh {
        vscl = HSCL_DOWN;
        yf = scaling(sh, dh) + 1;
    } else if sh < dh {
        vscl = HSCL_UP;
        yf = scaling(sh - 1, dh - 1) << 16;
    }
    let src_words = (s.stride / 4) as u32;
    let dst_words = (d.stride / 4) as u32;
    let bitblt = if blend.is_some() { BITBLT_SRC_SRC1_TO_DST } else { 0 };
    c[W_MODE_CTRL] = RENDER_BITBLT | (bitblt << 3) | (1 << 6);
    c[W_SRC_INFO] = sf | (ss << 4) | (hscl << 14) | (vscl << 16);
    c[W_SRC_BASE] = s.addr() as u32;
    c[W_SRC_VIR] = (src_words & 0x7FFF) | ((src_words & 0x3FF) << 16);
    c[W_SRC_ACT] = (sw - 1) | ((sh - 1) << 16);
    c[W_SRC_X_FACTOR] = xf;
    c[W_SRC_Y_FACTOR] = yf;
    c[W_DST_INFO] = df | (ds << 4);
    c[W_DST_BASE] = d.addr() as u32;
    c[W_DST_VIR] = dst_words & 0x7FFF;
    c[W_DST_ACT] = (dw - 1) | ((dh - 1) << 16);
    if let Some(a) = blend {
        // the destination is read back as the second source (src1)
        c[W_SRC1_BASE] = d.addr() as u32;
        c[W_DST_INFO] |= ((df & 7) << 7) | ((ds & 3) << 10);
        c[W_DST_VIR] |= (dst_words & 0x7FFF) << 16;
        c[W_ALPHA_CTRL0] = a[0];
        c[W_ALPHA_CTRL1] = a[1];
    }
    c[W_MMU_CTRL1] = 0;
    c
}

/// The command words for a colour fill of `d` with the register colour `reg`.
fn cmd_fill(d: &Rect, reg: u32) -> [u32; 32] {
    let mut c = [0u32; 32];
    let (df, ds) = hw_fmt(d.fmt).unwrap_or((HW_XBGR8888, SWAP_RB));
    let dst_words = (d.stride / 4) as u32;
    c[W_MODE_CTRL] = RENDER_FILL | (1 << 6);
    c[W_SRC_INFO] = df | (ds << 4);
    c[W_SRC_FG_COLOR] = reg;
    c[W_DST_INFO] = df | (ds << 4);
    c[W_DST_BASE] = d.addr() as u32;
    c[W_DST_VIR] = dst_words & 0x7FFF;
    c[W_DST_ACT] = (d.w as u32 - 1) | ((d.h as u32 - 1) << 16);
    c[W_MMU_CTRL1] = 0;
    c
}

/// Candidate ALPHA_CTRL0/1 for "premultiplied source over an opaque XRGB
/// destination": out = src + dst * (1 - src_alpha). The self-test keeps the
/// first that matches the model. Fields (rga-hw.h): CTRL0 b0 enable, b4-11 src
/// global alpha, b12-19 dst global alpha; CTRL1 m0 (colour): b0 dst colour
/// mode, b1 src colour mode, b2-4 dst factor, b5-7 src factor, b8 dst alpha
/// calc, b9 src alpha calc, b10-11 dst blend (0 global, 1 per pixel), b12-13
/// src blend, b14 dst alpha reverse, b15 src alpha reverse; m1 (alpha) at +16.
const FACTOR_ONE: u32 = 1;
const FACTOR_OTHER_REVERSE: u32 = 3;
const BLEND_GLOBAL: u32 = 0;
const BLEND_NORMAL: u32 = 1;
fn ctrl1(dst_blend: u32, cal: u32) -> u32 {
    let m0 = (FACTOR_OTHER_REVERSE << 2) | (FACTOR_ONE << 5) | (cal << 8) | (cal << 9) | (dst_blend << 10) | (BLEND_NORMAL << 12);
    let m1 = (FACTOR_OTHER_REVERSE << 16) | (FACTOR_ONE << 19) | (cal << 22) | (cal << 23) | (dst_blend << 24) | (BLEND_NORMAL << 26);
    m0 | m1
}
const CTRL0_ON: u32 = 1 | (0xFF << 4) | (0xFF << 12);
fn blend_candidate(i: usize) -> [u32; 2] {
    match i {
        0 => [CTRL0_ON, ctrl1(BLEND_GLOBAL, 1)],
        1 => [CTRL0_ON, ctrl1(BLEND_NORMAL, 1)],
        _ => [CTRL0_ON, ctrl1(BLEND_GLOBAL, 0)],
    }
}

// ---------------------------------------------------------------- the hardware
/// Run one command buffer; wait for "all commands done" (polling, yielding
/// after the first 300 us); false on a 100 ms timeout.
fn run(c: &[u32; 32]) -> bool {
    let cmd = unsafe { &mut *core::ptr::addr_of_mut!(CMD) };
    cmd.0 = *c;
    let p = core::ptr::addr_of!(CMD) as u64;
    smp::dcache_clean(p, 128);
    wr(BASE + CMD_BASE, p as u32);
    wr(BASE + SYS_CTRL, 0x00);
    wr(BASE + SYS_CTRL, 0x22);
    wr(BASE + INT, 0x600);
    wr(BASE + CMD_CTRL, 0x1);
    let t0 = time::uptime_ms_raw();
    let mut spins = 0u32;
    loop {
        let f = rd(BASE + INT) & 0xF;
        if f & INT_ALL_CMD_DONE != 0 {
            wr(BASE + INT, f << 4);
            return true;
        }
        if time::uptime_ms_raw().saturating_sub(t0) > 100 {
            wr(BASE + INT, f << 4);
            return false;
        }
        spins += 1;
        if spins > 3000 {
            sched::pause();
        }
    }
}

fn clean(span: (usize, usize)) {
    smp::dcache_clean(span.0 as u64, span.1 as u64);
}

fn hw_bitblt(s: &Rect, d: &Rect, blend: Option<[u32; 2]>) -> bool {
    clean(s.span());
    clean(d.span());
    let ok = run(&cmd_bitblt(s, d, blend));
    clean(d.span());
    ok
}

fn hw_fill(d: &Rect, reg: u32) -> bool {
    clean(d.span());
    let ok = run(&cmd_fill(d, reg));
    clean(d.span());
    ok
}

// ---------------------------------------------------------------- pixels (CPU)
fn rd_px(a: usize) -> u32 {
    unsafe { core::ptr::read_volatile(a as *const u32) }
}
fn wr_px(a: usize, v: u32) {
    unsafe { core::ptr::write_volatile(a as *mut u32, v) }
}

/// Premultiplied ARGB `s` over XRGB `d` (0xXXRRGGBB), per channel rounded.
pub fn blend_px(s: u32, d: u32) -> u32 {
    let a = s >> 24;
    let inv = 255 - a;
    let ch = |sh: u32| -> u32 {
        let sc = (s >> sh) & 0xFF;
        let dc = (d >> sh) & 0xFF;
        (sc + (dc * inv + 127) / 255).min(255)
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Bilinear sample of a w x h XRGB/ARGB buffer at output pixel (ox, oy) of an
/// ow x oh image (centre-aligned), per channel; the model for SCALE.
pub fn bilinear(get: &dyn Fn(usize, usize) -> u32, w: usize, h: usize, ow: usize, oh: usize, ox: usize, oy: usize) -> u32 {
    let fx = ((ox * 2 + 1) * w) as i64 * 256 / (ow as i64 * 2) - 128;
    let fy = ((oy * 2 + 1) * h) as i64 * 256 / (oh as i64 * 2) - 128;
    let (fx, fy) = (fx.max(0), fy.max(0));
    let (x0, y0) = ((fx >> 8) as usize, (fy >> 8) as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (ax, ay) = ((fx & 255) as u32, (fy & 255) as u32);
    let p = [get(x0, y0), get(x1, y0), get(x0, y1), get(x1, y1)];
    let mut out = 0u32;
    for sh in [0u32, 8, 16, 24] {
        let c = |v: u32| (v >> sh) & 0xFF;
        let top = c(p[0]) * (256 - ax) + c(p[1]) * ax;
        let bot = c(p[2]) * (256 - ax) + c(p[3]) * ax;
        let v = (top * (256 - ay) + bot * ay + 32768) >> 16;
        out |= v.min(255) << sh;
    }
    out
}

fn cpu_fill(d: &Rect, color: u32) {
    let a = color >> 24;
    for y in 0..d.h {
        for x in 0..d.w {
            let p = d.px(x, y);
            if a == 255 {
                wr_px(p, color & 0x00FF_FFFF);
            } else {
                // a straight-alpha colour over the destination
                let pre = ((((color >> 16) & 0xFF) * a / 255) << 16) | ((((color >> 8) & 0xFF) * a / 255) << 8) | ((color & 0xFF) * a / 255) | (a << 24);
                wr_px(p, blend_px(pre, rd_px(p)));
            }
        }
    }
}

fn cpu_copy(s: &Rect, d: &Rect) {
    // row order chosen so an overlapping move never reads what it wrote
    let down = d.addr() > s.addr();
    for i in 0..s.h {
        let y = if down { s.h - 1 - i } else { i };
        let (sp, dp) = (s.px(0, y), d.px(0, y));
        if dp > sp && dp < sp + s.w * 4 {
            for x in (0..s.w).rev() {
                wr_px(dp + x * 4, rd_px(sp + x * 4));
            }
        } else {
            for x in 0..s.w {
                wr_px(dp + x * 4, rd_px(sp + x * 4));
            }
        }
    }
}

fn cpu_blend(s: &Rect, d: &Rect) {
    for y in 0..s.h {
        for x in 0..s.w {
            let p = d.px(x, y);
            wr_px(p, blend_px(rd_px(s.px(x, y)), rd_px(p)));
        }
    }
}

// ---------------------------------------------------------------- self-test
fn t_src() -> usize {
    core::ptr::addr_of!(TSRC) as usize
}
fn t_dst() -> usize {
    core::ptr::addr_of!(TDST) as usize
}
fn t_rect(base: usize, fmt: u32, x: usize, y: usize, w: usize, h: usize) -> Rect {
    Rect { base, stride: TEST_W * 4, fmt, x, y, w, h }
}
/// A pattern with every byte varying, the X byte included.
fn pattern(i: usize) -> u32 {
    (i as u32).wrapping_mul(0x9E37_79B1)
}

/// What COPY did with the X byte of XRGB8888: Some(None) = preserved,
/// Some(Some(v)) = rewritten as the constant v, None = the colour bytes
/// themselves differ (or the job timed out).
fn test_copy() -> Option<Option<u8>> {
    for i in 0..TEST_W * TEST_H {
        wr_px(t_src() + i * 4, pattern(i));
        wr_px(t_dst() + i * 4, 0x9A12_3456);
    }
    let s = t_rect(t_src(), FMT_XRGB, 3, 5, 24, 20);
    let d = t_rect(t_dst(), FMT_XRGB, 7, 9, 24, 20);
    if !hw_bitblt(&s, &d, None) {
        return None;
    }
    let mut x_same = true;
    let mut x_const: Option<u8> = None;
    let mut x_is_const = true;
    for y in 0..TEST_H {
        for x in 0..TEST_W {
            let got = rd_px(t_dst() + (y * TEST_W + x) * 4);
            let inside = x >= 7 && x < 31 && y >= 9 && y < 29;
            let want = if inside { pattern((y - 9 + 5) * TEST_W + (x - 7 + 3)) } else { 0x9A12_3456 };
            if got & 0x00FF_FFFF != want & 0x00FF_FFFF {
                return None;
            }
            if inside {
                let gx = (got >> 24) as u8;
                if gx != (want >> 24) as u8 {
                    x_same = false;
                }
                match x_const {
                    None => x_const = Some(gx),
                    Some(c) if c != gx => x_is_const = false,
                    _ => {}
                }
            } else if got != want {
                return None;
            }
        }
    }
    if x_same {
        Some(None)
    } else if x_is_const {
        Some(x_const)
    } else {
        None
    }
}

fn test_fill() -> bool {
    for i in 0..TEST_W * TEST_H {
        wr_px(t_dst() + i * 4, 0x0012_3456);
    }
    let d = t_rect(t_dst(), FMT_XRGB, 4, 4, 16, 16);
    if !hw_fill(&d, 0x1122_3344) {
        return false;
    }
    // which register byte reached each pixel byte (memory order B, G, R, X)
    let got = rd_px(d.px(0, 0)).to_le_bytes();
    let reg = 0x1122_3344u32.to_le_bytes();
    let mut map = [0u8; 4];
    for i in 0..3 {
        match reg.iter().position(|&r| r == got[i]) {
            Some(j) => map[i] = j as u8,
            None => return false,
        }
    }
    if map[0] == map[1] || map[1] == map[2] || map[0] == map[2] {
        return false;
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(FILL_MAP), map) };
    for y in 0..TEST_H {
        for x in 0..TEST_W {
            let v = rd_px(t_dst() + (y * TEST_W + x) * 4);
            let inside = x >= 4 && x < 20 && y >= 4 && y < 20;
            if inside && v.to_le_bytes()[..3] != got[..3] {
                return false;
            }
            if !inside && v != 0x0012_3456 {
                return false;
            }
        }
    }
    true
}

/// The register value that fills with the engine colour 0xAARRGGBB (opaque).
fn fill_reg(color: u32) -> u32 {
    let map = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(FILL_MAP)) };
    let want = [(color & 0xFF) as u8, ((color >> 8) & 0xFF) as u8, ((color >> 16) & 0xFF) as u8, 0xFF];
    let mut reg = [0u8; 4];
    for i in 0..3 {
        reg[map[i] as usize] = want[i];
    }
    u32::from_le_bytes(reg)
}

fn test_scale() -> bool {
    // an 8 x 8 gradient scaled to 16 x 16 and to 4 x 4, against the bilinear model
    for y in 0..8 {
        for x in 0..8 {
            wr_px(t_src() + (y * TEST_W + x) * 4, ((x as u32 * 32) << 16) | ((y as u32 * 32) << 8) | 128);
        }
    }
    let get = |x: usize, y: usize| rd_px(t_src() + (y * TEST_W + x) * 4);
    for &(ow, oh) in &[(16usize, 16usize), (4, 4)] {
        for i in 0..TEST_W * TEST_H {
            wr_px(t_dst() + i * 4, 0x0012_3456);
        }
        let s = t_rect(t_src(), FMT_XRGB, 0, 0, 8, 8);
        let d = t_rect(t_dst(), FMT_XRGB, 2, 2, ow, oh);
        if !hw_bitblt(&s, &d, None) {
            return false;
        }
        for y in 0..TEST_H {
            for x in 0..TEST_W {
                let v = rd_px(t_dst() + (y * TEST_W + x) * 4);
                let inside = x >= 2 && x < 2 + ow && y >= 2 && y < 2 + oh;
                if !inside {
                    if v != 0x0012_3456 {
                        return false;
                    }
                    continue;
                }
                let m = bilinear(&get, 8, 8, ow, oh, x - 2, y - 2);
                for sh in [0u32, 8, 16] {
                    let (a, b) = (((v >> sh) & 0xFF) as i32, ((m >> sh) & 0xFF) as i32);
                    if (a - b).abs() > 24 {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn test_blend(cfg: [u32; 2]) -> bool {
    let srcs = [0xFFC8_6432u32, 0x8064_3219, 0x4028_140A, 0x0000_0000, 0xC096_4B25];
    let dsts = [0x000A_141Eu32, 0x00FF_FFFF, 0x0000_0000, 0x0080_4020];
    for i in 0..TEST_W * TEST_H {
        wr_px(t_src() + i * 4, srcs[i % srcs.len()]);
        wr_px(t_dst() + i * 4, dsts[(i / TEST_W) % dsts.len()]);
    }
    let s = t_rect(t_src(), FMT_ARGB, 1, 1, 16, 16);
    let d = t_rect(t_dst(), FMT_XRGB, 5, 3, 16, 16);
    let before: [u32; 4] = dsts;
    if !hw_bitblt(&s, &d, Some(cfg)) {
        return false;
    }
    for y in 0..TEST_H {
        for x in 0..TEST_W {
            let v = rd_px(t_dst() + (y * TEST_W + x) * 4) & 0x00FF_FFFF;
            let inside = x >= 5 && x < 21 && y >= 3 && y < 19;
            if !inside {
                if v != before[y % dsts.len()] {
                    return false;
                }
                continue;
            }
            let si = ((y - 3 + 1) * TEST_W + (x - 5 + 1)) % srcs.len();
            let m = blend_px(srcs[si], before[y % dsts.len()]);
            for sh in [0u32, 8, 16] {
                let (a, b) = (((v >> sh) & 0xFF) as i32, ((m >> sh) & 0xFF) as i32);
                if (a - b).abs() > 2 {
                    return false;
                }
            }
        }
    }
    true
}

/// At boot: find the block, prove each operation on scratch pixels, and
/// publish only what matched. `hom3os.rga=off` skips it.
pub fn init(off: bool) {
    if off {
        puts("    rga: off (hom3os.rga=off)\n");
        return;
    }
    puts("    rga: RGA2 in the VDPU power domain: ");
    match soc::pd_power_on(&soc::PD_VDPU) {
        Ok(what) => puts(what),
        Err(e) => {
            puts("unusable (");
            puts(e);
            puts("): no /dev/hom3/rga\n");
            return;
        }
    }
    puts("; touching RGA2 @0xfdb80000 (log stops here = bus stall)\n");
    let v = rd(BASE + VERSION);
    puts("    rga: RGA2 version ");
    put_dec(v >> 24);
    puts(".");
    put_dec((v >> 20) & 0xF);
    puts(" (");
    put_hex(v as u64);
    puts(")");
    if v == 0 || v == 0xFFFF_FFFF {
        puts(": not answering, no /dev/hom3/rga\n");
        return;
    }
    let mut ops = 0u32;
    let mut flags = 0u32;
    match test_copy() {
        Some(None) => {
            ops |= 1 << OP_COPY;
            flags |= INFO_X_PRESERVED;
            puts("; COPY ok (X byte kept)");
        }
        Some(Some(xv)) => {
            ops |= 1 << OP_COPY;
            puts("; COPY ok (X byte written as ");
            put_hex(xv as u64);
            puts(")");
        }
        None => {
            puts("; COPY differs or timed out: no /dev/hom3/rga\n");
            return;
        }
    }
    if test_fill() {
        ops |= 1 << OP_FILL;
        puts(", FILL ok");
    } else {
        puts(", FILL differs (CPU)");
    }
    if test_scale() {
        ops |= 1 << OP_SCALE;
        puts(", SCALE ok");
    } else {
        puts(", SCALE differs (CPU)");
    }
    let mut blend_ok = false;
    for i in 0..3 {
        let cfg = blend_candidate(i);
        if test_blend(cfg) {
            unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(BLEND_CFG), cfg) };
            ops |= 1 << OP_BLEND;
            blend_ok = true;
            puts(", BLEND ok (encoding ");
            put_dec(i as u32 + 1);
            puts(")");
            break;
        }
    }
    if !blend_ok {
        puts(", BLEND differs (CPU)");
    }
    if blend_ok && ops & (1 << OP_SCALE) != 0 {
        flags |= INFO_SCALE_BLENDS;
    }
    let fmts = (1 << FMT_XRGB) | (1 << FMT_ARGB);
    let i = [v, ops, fmts, MAX_DIM, MAX_DIM, MAX_OPS, flags, 0];
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(INFO), i);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(AVAILABLE), true);
    }
    puts("; /dev/hom3/rga is up\n");
}

// ---------------------------------------------------------------- the device
fn user(ptr: u64, len: u64) -> Option<&'static [u8]> {
    if len == 0 || !proc::in_user(ptr as usize, len as usize) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) })
}

/// A buffer span a program may hand to the hardware: in program memory, and
/// on no absent (guard) page.
fn span_ok(span: (usize, usize)) -> bool {
    let (a, n) = span;
    if n == 0 || !proc::in_user(a, n) {
        return false;
    }
    let mut p = a & !0xFFF;
    while p < a + n {
        if crate::mmu::page_valid(p as u64) == Some(false) {
            return false;
        }
        p += 0x1000;
    }
    true
}

/// A validated operation: its rectangles and what to do.
#[derive(Clone, Copy)]
struct Plan {
    op: u32,
    s: Rect,
    d: Rect,
    color: u32,
}

/// Check one operation; Err(EINVAL / EFAULT).
fn plan(o: &Op) -> Result<Plan, i64> {
    if o.dw < 1 || o.dh < 1 || o.dx < 0 || o.dy < 0 || o.dw as u32 > MAX_DIM || o.dh as u32 > MAX_DIM || o.dst_stride % 4 != 0 || (o.dst_stride as u64) < o.dw as u64 * 4 {
        return Err(EINVAL);
    }
    if hw_fmt(o.dst_fmt).is_none() {
        return Err(EINVAL);
    }
    let mut d = Rect { base: o.dst as usize, stride: o.dst_stride as usize, fmt: o.dst_fmt, x: o.dx as usize, y: o.dy as usize, w: o.dw as usize, h: o.dh as usize };
    let mut s = d;
    match o.op {
        OP_FILL => {
            if !span_ok(d.span()) {
                return Err(EFAULT);
            }
        }
        OP_COPY | OP_BLEND | OP_SCALE => {
            if o.sw < 1 || o.sh < 1 || o.sx < 0 || o.sy < 0 || o.sw as u32 > MAX_DIM || o.sh as u32 > MAX_DIM || o.src_stride % 4 != 0 || (o.src_stride as u64) < o.sw as u64 * 4 {
                return Err(EINVAL);
            }
            if hw_fmt(o.src_fmt).is_none() {
                return Err(EINVAL);
            }
            s = Rect { base: o.src as usize, stride: o.src_stride as usize, fmt: o.src_fmt, x: o.sx as usize, y: o.sy as usize, w: o.sw as usize, h: o.sh as usize };
            match o.op {
                OP_COPY => {
                    if o.src_fmt != o.dst_fmt {
                        return Err(EINVAL);
                    }
                }
                OP_BLEND => {
                    if o.src_fmt != FMT_ARGB || o.dst_fmt != FMT_XRGB {
                        return Err(EINVAL);
                    }
                }
                _ => {
                    if o.dst_fmt != FMT_XRGB || s.w * 16 < d.w || d.w * 16 < s.w || s.h * 16 < d.h || d.h * 16 < s.h {
                        return Err(EINVAL);
                    }
                    if o.src_fmt == FMT_ARGB && info()[6] & INFO_SCALE_BLENDS == 0 {
                        return Err(EINVAL);
                    }
                }
            }
            if o.op != OP_SCALE {
                if o.flags & FLAG_CLIP != 0 {
                    let (w, h) = (s.w.min(d.w), s.h.min(d.h));
                    s.w = w;
                    d.w = w;
                    s.h = h;
                    d.h = h;
                } else if s.w != d.w || s.h != d.h {
                    return Err(EINVAL);
                }
            }
            if !span_ok(s.span()) || !span_ok(d.span()) {
                return Err(EFAULT);
            }
        }
        OP_MASK => return Err(EINVAL), // A8 masks are not provided (docs/OS-ABI.md)
        _ => return Err(EINVAL),
    }
    Ok(Plan { op: o.op, s, d, color: o.color })
}

fn overlaps(s: &Rect, d: &Rect) -> bool {
    let (sa, sn) = s.span();
    let (da, dn) = d.span();
    sa < da + dn && da < sa + sn
}

/// Do one validated operation. False only if the hardware timed out.
fn execute(p: &Plan) -> bool {
    let ops = info()[1];
    match p.op {
        OP_FILL => {
            if p.color >> 24 == 255 && ops & (1 << OP_FILL) != 0 && p.d.w >= 2 && p.d.h >= 2 {
                hw_fill(&p.d, fill_reg(p.color))
            } else {
                cpu_fill(&p.d, p.color);
                true
            }
        }
        OP_COPY => {
            if !overlaps(&p.s, &p.d) && p.d.w >= 2 && p.d.h >= 2 {
                hw_bitblt(&p.s, &p.d, None)
            } else {
                cpu_copy(&p.s, &p.d);
                true
            }
        }
        OP_BLEND => {
            if ops & (1 << OP_BLEND) != 0 && !overlaps(&p.s, &p.d) && p.d.w >= 2 && p.d.h >= 2 {
                let cfg = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(BLEND_CFG)) };
                hw_bitblt(&p.s, &p.d, Some(cfg))
            } else {
                cpu_blend(&p.s, &p.d);
                true
            }
        }
        _ => {
            let blend = if p.s.fmt == FMT_ARGB { Some(unsafe { core::ptr::read_volatile(core::ptr::addr_of!(BLEND_CFG)) }) } else { None };
            hw_bitblt(&p.s, &p.d, blend)
        }
    }
}

pub fn ioctl(req: u64, arg: u64) -> i64 {
    match req {
        RGA_INFO => {
            let i = info();
            if !proc::in_user(arg as usize, 32) {
                return EFAULT;
            }
            for (k, v) in i.iter().enumerate() {
                unsafe { core::ptr::write_volatile((arg as usize + k * 4) as *mut u32, *v) };
            }
            0
        }
        RGA_RUN => {
            let hdr = match user(arg, 16) {
                Some(h) => h,
                None => return EFAULT,
            };
            let ops_ptr = le32(hdr, 0) as u64 | ((le32(hdr, 4) as u64) << 32);
            let count = le32(hdr, 8);
            if count == 0 || count > MAX_OPS {
                return EINVAL;
            }
            let recs = match user(ops_ptr, count as u64 * RECORD as u64) {
                Some(r) => r,
                None => return EFAULT,
            };
            // every operation checked before any runs
            let mut plans = [Plan { op: 0, s: Rect { base: 0, stride: 4, fmt: 1, x: 0, y: 0, w: 1, h: 1 }, d: Rect { base: 0, stride: 4, fmt: 1, x: 0, y: 0, w: 1, h: 1 }, color: 0 }; MAX_OPS as usize];
            for k in 0..count as usize {
                match plan(&op_from(&recs[k * RECORD..k * RECORD + RECORD])) {
                    Ok(p) => plans[k] = p,
                    Err(e) => {
                        if e == EINVAL {
                            unsafe { core::ptr::write_volatile((arg as usize + 12) as *mut u32, k as u32) };
                        }
                        return e;
                    }
                }
            }
            // one batch at a time on the block
            lock();
            let mut failed: Option<usize> = None;
            for k in 0..count as usize {
                if !execute(&plans[k]) {
                    failed = Some(k);
                    break;
                }
            }
            unlock();
            match failed {
                None => 0,
                Some(k) => {
                    unsafe { core::ptr::write_volatile((arg as usize + 12) as *mut u32, k as u32) };
                    EINVAL
                }
            }
        }
        _ => EINVAL,
    }
}
