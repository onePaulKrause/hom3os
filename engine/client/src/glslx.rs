//! A checked shader run: first worked through once for a draw with the draw's own uniform
//! values, which leaves a short list of plain operations on whole rows of numbers (everything
//! that depends only on uniforms and constants is already worked out, the branches a uniform
//! decides are already taken, loops are laid out turn by turn); then that list is run for 64
//! vertices or pixels at a time.
//!
//! Where the language branches on something that differs from pixel to pixel, both sides are
//! run and each changed variable takes the side that applies to its pixel; a side nobody of the
//! 64 takes is skipped. return, break, continue and discard are flags a later statement is
//! held back by, exactly as the language orders them.

use crate::glslc::{base_of, has_effects, Arg, Bi, Bop, LoopS, Pl, Shader, SwitchS, Ty, Uop, B, PK, S, TRUE, X, XK};

/// How many vertices or pixels one run of a program covers.
pub const L: usize = 64;
/// A loop is laid out for at most this many turns.
/// The most turns of a loop whose length depends on the pixel (each turn is worked through for
/// those still in it); a loop whose length is known for the draw runs as long as it says.
const MAX_TURNS: usize = 1024;
/// A draw's program may grow to this many operations.
const MAX_OPS: usize = 400_000;
/// The most turns all the loops of a shader may take while it is worked through for a draw (a
/// loop that never ends must not hold the engine).
const MAX_SPINS: usize = 1_000_000;
/// A side of a branch shorter than this is not worth a test to skip it.
const SKIP_MIN: usize = 6;

// ------------------------------------------------------------------ the arithmetic, one number

// a quarter turn in three parts, the first with few bits (a whole number of them is exact)
const PIO2_A: f32 = 1.570_312_5;
const PIO2_B: f32 = 4.837_512_969_970_703e-4;
const PIO2_C: f32 = 7.549_789_954_891_882e-8;
const BIG: f32 = 8_388_608.0;

/// The nearest whole number, halves to the even one (as the processor rounds).
#[inline(always)]
pub fn k_rint(x: f32) -> f32 {
    let c = if x >= 0.0 { BIG } else { -BIG };
    let t = (x + c) - c;
    if x.abs() < BIG { t } else { x }
}
#[inline(always)]
pub fn k_floor(x: f32) -> f32 {
    let t = k_rint(x);
    if t > x { t - 1.0 } else { t }
}
#[inline(always)]
pub fn k_ceil(x: f32) -> f32 {
    let t = k_rint(x);
    if t < x { t + 1.0 } else { t }
}
#[inline(always)]
pub fn k_trunc(x: f32) -> f32 {
    if x < 0.0 { k_ceil(x) } else { k_floor(x) }
}
#[inline(always)]
pub fn k_fract(x: f32) -> f32 {
    x - k_floor(x)
}
#[inline(always)]
pub fn k_min(a: f32, b: f32) -> f32 {
    if b < a { b } else { a }
}
#[inline(always)]
pub fn k_max(a: f32, b: f32) -> f32 {
    if a < b { b } else { a }
}
#[inline(always)]
pub fn k_mod(a: f32, b: f32) -> f32 {
    a - b * k_floor(a / b)
}
// The polynomials of k_sin, k_cos, k_exp, k_log and k_atan are the single-precision ones of the
// Cephes Mathematical Library by Stephen L. Moshier (THIRD_PARTY_NOTICES.md).

/// The sine and the cosine of what is left of x after the nearest whole number of quarter turns
/// is taken off it (within an eighth of a turn of nought: the sine comes to 0 and the cosine to
/// 1 there exactly), and that number of quarter turns' two lowest bits.
#[inline(always)]
fn sin_cos_part(x: f32) -> (f32, f32, u32) {
    let k = k_rint(x * std::f32::consts::FRAC_2_PI);
    let r = ((x - k * PIO2_A) - k * PIO2_B) - k * PIO2_C;
    let z = r * r;
    let s = ((-1.951_529_6e-4 * z + 8.332_161e-3) * z - 1.666_665_5e-1) * z * r + r;
    let c = ((2.443_315_7e-5 * z - 1.388_731_6e-3) * z + 4.166_664_6e-2) * z * z - 0.5 * z + 1.0;
    // (k is a whole number: added to one and a half times 2^23 its low bits sit at the bottom)
    (s, c, (k + 12_582_912.0).to_bits())
}
#[inline(always)]
pub fn k_sin(x: f32) -> f32 {
    let (s, c, q) = sin_cos_part(x);
    let a = if q & 1 != 0 { c } else { s };
    if q & 2 != 0 { -a } else { a }
}
#[inline(always)]
pub fn k_cos(x: f32) -> f32 {
    let (s, c, q) = sin_cos_part(x);
    let b = if q & 1 != 0 { s } else { c };
    if q.wrapping_add(1) & 2 != 0 { -b } else { b }
}
#[inline(always)]
pub fn k_tan(x: f32) -> f32 {
    let (s, c, q) = sin_cos_part(x);
    if q & 1 != 0 { -c / s } else { s / c }
}
#[inline(always)]
pub fn k_exp(x: f32) -> f32 {
    let x = if x > 88.722_83 { 88.722_83 } else { x };
    let x = if x < -87.336_54 { -87.336_54 } else { x };
    let k = k_rint(x * std::f32::consts::LOG2_E);
    let r = (x - k * 0.693_359_375) - k * -2.121_944_4e-4;
    let p = (((((1.987_569_15e-4 * r + 1.398_199_950_7e-3) * r + 8.333_451_907_3e-3) * r + 4.166_579_589_4e-2) * r + 1.666_666_545_9e-1) * r + 5.000_000_120_1e-1) * r * r + r + 1.0;
    // 2^k from its bits (k + 127 is a small whole number: its bits sit at the bottom of the sum)
    let e = ((k + 127.0 + BIG).to_bits() & 0xFF) << 23;
    p * f32::from_bits(e)
}
#[inline(always)]
pub fn k_log(x: f32) -> f32 {
    let bits = x.to_bits();
    let e0 = ((bits >> 23) & 0xFF) as i32 - 126;
    let m0 = f32::from_bits((bits & 0x007F_FFFF) | 0x3F00_0000);
    let small = m0 < std::f32::consts::FRAC_1_SQRT_2;
    let e = (if small { e0 - 1 } else { e0 }) as f32;
    let m = if small { m0 + m0 - 1.0 } else { m0 - 1.0 };
    let z = m * m;
    let y = ((((((((7.037_683_629_2e-2 * m - 1.151_461_031e-1) * m + 1.167_699_874e-1) * m - 1.242_014_084_6e-1) * m + 1.424_932_278_7e-1) * m - 1.666_805_766_5e-1) * m + 2.000_071_476_5e-1) * m
        - 2.499_999_399_3e-1)
        * m
        + 3.333_333_117_4e-1)
        * m
        * z;
    let y = y + -2.121_944_4e-4 * e;
    let y = y + -0.5 * z;
    let r = m + y + 0.693_359_375 * e;
    let r = if x == f32::INFINITY { x } else { r };
    let r = if x == 0.0 { f32::NEG_INFINITY } else { r };
    if x < 0.0 || x != x { f32::NAN } else { r }
}
#[inline(always)]
pub fn k_pow(x: f32, y: f32) -> f32 {
    let r = k_exp(y * k_log(x.abs()));
    // a negative number to a whole power keeps its sign for the odd ones
    let whole = k_floor(y) == y;
    let h = y * 0.5;
    let odd = whole && k_floor(h) != h;
    let r = if x < 0.0 { if whole { if odd { -r } else { r } } else { f32::NAN } } else { r };
    let r = if x == 0.0 { if y > 0.0 { 0.0 } else if y == 0.0 { 1.0 } else { f32::INFINITY } } else { r };
    if y == 0.0 { 1.0 } else { r }
}
#[inline(always)]
pub fn k_atan(x: f32) -> f32 {
    let neg = x < 0.0;
    let a = x.abs();
    let big = a > 2.414_213_5;
    let mid = a > 0.414_213_57;
    let y0 = if big { std::f32::consts::FRAC_PI_2 } else if mid { std::f32::consts::FRAC_PI_4 } else { 0.0 };
    let t = if big { -1.0 / a } else if mid { (a - 1.0) / (a + 1.0) } else { a };
    let z = t * t;
    let y = y0 + ((((8.053_744_495_38e-2 * z - 1.387_768_560_32e-1) * z + 1.997_771_064_78e-1) * z - 3.333_294_915_39e-1) * z * t + t);
    if neg { -y } else { y }
}
#[inline(always)]
pub fn k_atan2(y: f32, x: f32) -> f32 {
    let a = k_atan(y / x);
    let a = if x < 0.0 { if y < 0.0 { a - std::f32::consts::PI } else { a + std::f32::consts::PI } } else { a };
    if x == 0.0 && y == 0.0 { 0.0 } else { a }
}
#[inline(always)]
pub fn k_asin(x: f32) -> f32 {
    k_atan2(x, ((1.0 - x) * (1.0 + x)).sqrt())
}
#[inline(always)]
pub fn k_acos(x: f32) -> f32 {
    k_atan2(((1.0 - x) * (1.0 + x)).sqrt(), x)
}
#[inline(always)]
pub fn k_sinh(x: f32) -> f32 {
    (k_exp(x) - k_exp(-x)) * 0.5
}
#[inline(always)]
pub fn k_cosh(x: f32) -> f32 {
    (k_exp(x) + k_exp(-x)) * 0.5
}
#[inline(always)]
pub fn k_tanh(x: f32) -> f32 {
    1.0 - 2.0 / (k_exp(2.0 * x) + 1.0)
}
#[inline(always)]
pub fn k_clamp(x: f32, lo: f32, hi: f32) -> f32 {
    k_min(k_max(x, lo), hi)
}
#[inline(always)]
pub fn k_smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = k_clamp((x - e0) / (e1 - e0), 0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
#[inline(always)]
fn m(b: bool) -> u32 {
    if b { TRUE } else { 0 }
}
#[inline(always)]
fn f(x: u32) -> f32 {
    f32::from_bits(x)
}

// ------------------------------------------------------------------------- the operations

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Oc {
    Nop,
    /// when none of the 64 has the mask a: carry on at operation d
    Skip,
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    Mod,
    Pow,
    Atan2,
    Step,
    Lt,
    Le,
    Eq,
    Ne,
    Neg,
    Abs,
    Sign,
    Floor,
    Ceil,
    Fract,
    Trunc,
    Round,
    RoundEven,
    Sqrt,
    Rsqrt,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Exp,
    Log,
    Exp2,
    Log2,
    Sinh,
    Cosh,
    Tanh,
    IsNan,
    IsInf,
    Clamp,
    Mix,
    Smooth,
    /// a: the mask, b: where it is set, c: where it is not
    Sel,
    IAdd,
    ISub,
    IMul,
    IDiv,
    IMod,
    UDiv,
    UMod,
    INeg,
    IAbs,
    ISign,
    IMin,
    IMax,
    UMin,
    UMax,
    ILt,
    ILe,
    ULt,
    ULe,
    IEq,
    INe,
    Shl,
    Sar,
    Shr,
    And,
    Or,
    Xor,
    Not,
    I2F,
    U2F,
    F2I,
    F2U,
    /// a mask as 1.0 or 0.0, as 1 or 0; a number as a mask (not zero)
    B2F,
    B2I,
    F2B,
    I2B,
    Dfdx,
    Dfdy,
    /// a texture read at (a, b): c is the unit times four plus the channel
    Tex,
    /// a texel read at whole (a, b)
    TexI,
    /// a texture's width (c: unit times two) or height (plus one)
    TexSize,
}

/// How many of an operation's a, b, c are registers.
fn arity(oc: Oc) -> usize {
    use Oc::*;
    match oc {
        Nop | TexSize => 0,
        Skip | Neg | Abs | Sign | Floor | Ceil | Fract | Trunc | Round | RoundEven | Sqrt | Rsqrt | Sin | Cos | Tan | Asin | Acos | Atan | Exp | Log | Exp2 | Log2 | Sinh | Cosh | Tanh | IsNan | IsInf | INeg | IAbs | ISign | Not | I2F
        | U2F | F2I | F2U | B2F | B2I | F2B | I2B | Dfdx | Dfdy => 1,
        Clamp | Mix | Smooth | Sel => 3,
        _ => 2,
    }
}

fn commutes(oc: Oc) -> bool {
    use Oc::*;
    matches!(oc, Add | Mul | Min | Max | Eq | Ne | IAdd | IMul | IMin | IMax | UMin | UMax | IEq | INe | And | Or | Xor)
}

/// One operation on constants (the same arithmetic the rows are run with).
fn fold(oc: Oc, a: u32, b: u32, c: u32) -> u32 {
    use Oc::*;
    let (ia, ib) = (a as i32, b as i32);
    match oc {
        Add => (f(a) + f(b)).to_bits(),
        Sub => (f(a) - f(b)).to_bits(),
        Mul => (f(a) * f(b)).to_bits(),
        Div => (f(a) / f(b)).to_bits(),
        Min => k_min(f(a), f(b)).to_bits(),
        Max => k_max(f(a), f(b)).to_bits(),
        Mod => k_mod(f(a), f(b)).to_bits(),
        Pow => k_pow(f(a), f(b)).to_bits(),
        Atan2 => k_atan2(f(a), f(b)).to_bits(),
        Step => (if f(b) < f(a) { 0.0f32 } else { 1.0 }).to_bits(),
        Lt => m(f(a) < f(b)),
        Le => m(f(a) <= f(b)),
        Eq => m(f(a) == f(b)),
        Ne => m(f(a) != f(b)),
        Neg => (-f(a)).to_bits(),
        Abs => f(a).abs().to_bits(),
        Sign => (if f(a) > 0.0 { 1.0f32 } else if f(a) < 0.0 { -1.0 } else { 0.0 }).to_bits(),
        Floor => k_floor(f(a)).to_bits(),
        Ceil => k_ceil(f(a)).to_bits(),
        Fract => k_fract(f(a)).to_bits(),
        Trunc => k_trunc(f(a)).to_bits(),
        Round => k_floor(f(a) + 0.5).to_bits(),
        RoundEven => k_rint(f(a)).to_bits(),
        Sqrt => f(a).sqrt().to_bits(),
        Rsqrt => (1.0 / f(a).sqrt()).to_bits(),
        Sin => k_sin(f(a)).to_bits(),
        Cos => k_cos(f(a)).to_bits(),
        Tan => k_tan(f(a)).to_bits(),
        Asin => k_asin(f(a)).to_bits(),
        Acos => k_acos(f(a)).to_bits(),
        Atan => k_atan(f(a)).to_bits(),
        Exp => k_exp(f(a)).to_bits(),
        Log => k_log(f(a)).to_bits(),
        Exp2 => k_exp(f(a) * std::f32::consts::LN_2).to_bits(),
        Log2 => (k_log(f(a)) * std::f32::consts::LOG2_E).to_bits(),
        Sinh => k_sinh(f(a)).to_bits(),
        Cosh => k_cosh(f(a)).to_bits(),
        Tanh => k_tanh(f(a)).to_bits(),
        IsNan => m(f(a) != f(a)),
        IsInf => m(f(a).abs() == f32::INFINITY),
        Clamp => k_clamp(f(a), f(b), f(c)).to_bits(),
        Mix => (f(a) * (1.0 - f(c)) + f(b) * f(c)).to_bits(),
        Smooth => k_smooth(f(a), f(b), f(c)).to_bits(),
        Sel => (b & a) | (c & !a),
        IAdd => ia.wrapping_add(ib) as u32,
        ISub => ia.wrapping_sub(ib) as u32,
        IMul => ia.wrapping_mul(ib) as u32,
        IDiv => (if ib == 0 { 0 } else { ia.wrapping_div(ib) }) as u32,
        IMod => (if ib == 0 { 0 } else { ia.wrapping_rem(ib) }) as u32,
        UDiv => if b == 0 { 0 } else { a / b },
        UMod => if b == 0 { 0 } else { a % b },
        INeg => ia.wrapping_neg() as u32,
        IAbs => ia.wrapping_abs() as u32,
        ISign => ia.signum() as u32,
        IMin => ia.min(ib) as u32,
        IMax => ia.max(ib) as u32,
        UMin => a.min(b),
        UMax => a.max(b),
        ILt => m(ia < ib),
        ILe => m(ia <= ib),
        ULt => m(a < b),
        ULe => m(a <= b),
        IEq => m(a == b),
        INe => m(a != b),
        Shl => a.wrapping_shl(b),
        Sar => ia.wrapping_shr(b) as u32,
        Shr => a.wrapping_shr(b),
        And => a & b,
        Or => a | b,
        Xor => a ^ b,
        Not => !a,
        I2F => (ia as f32).to_bits(),
        U2F => (a as f32).to_bits(),
        F2I => (f(a) as i32) as u32,
        F2U => f(a) as u32,
        B2F => a & 0x3F80_0000,
        B2I => a & 1,
        F2B => m(f(a) != 0.0),
        I2B => m(a != 0),
        Dfdx | Dfdy => 0,
        Nop | Skip | Tex | TexI | TexSize => 0,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Op {
    pub oc: Oc,
    pub d: u32,
    pub a: u32,
    pub b: u32,
    pub c: u32,
}

/// What a draw's program leaves in each place asked for: a constant, or a register.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Out {
    K(u32),
    R(u32),
}

/// A draw's program: plain operations on registers of 64 numbers each.
#[derive(Clone, Debug, Default)]
pub struct Prog {
    pub ops: Vec<Op>,
    pub nreg: usize,
    /// registers that hold one constant in all 64 places: (register, the number's bits)
    pub consts: Vec<(u32, u32)>,
    /// what the program reads that differs per vertex or pixel: (which input, its register)
    pub inputs: Vec<(u32, u32)>,
    pub outs: Vec<Out>,
    pub notes: Vec<String>,
}

/// What a program reads textures through.
pub trait Textures {
    /// One channel of the texture on a unit at (u, v).
    fn sample(&self, unit: u32, u: f32, v: f32, ch: usize) -> f32;
    /// One channel of the texel at whole (x, y).
    fn fetch(&self, unit: u32, x: i32, y: i32, ch: usize) -> f32;
    fn size(&self, unit: u32) -> (i32, i32);
}

pub struct NoTextures;
impl Textures for NoTextures {
    fn sample(&self, _u: u32, _x: f32, _y: f32, ch: usize) -> f32 {
        if ch == 3 { 1.0 } else { 0.0 }
    }
    fn fetch(&self, _u: u32, _x: i32, _y: i32, ch: usize) -> f32 {
        if ch == 3 { 1.0 } else { 0.0 }
    }
    fn size(&self, _u: u32) -> (i32, i32) {
        (1, 1)
    }
}

pub type Row = [u32; L];

#[inline(always)]
fn r1(regs: &mut [Row], d: usize, a: usize) -> (&mut Row, &Row) {
    let (lo, rest) = regs.split_at_mut(d);
    let (dm, hi) = rest.split_at_mut(1);
    (&mut dm[0], if a < d { &lo[a] } else { &hi[a - d - 1] })
}
#[inline(always)]
fn r2(regs: &mut [Row], d: usize, a: usize, b: usize) -> (&mut Row, &Row, &Row) {
    let (lo, rest) = regs.split_at_mut(d);
    let (dm, hi) = rest.split_at_mut(1);
    (&mut dm[0], if a < d { &lo[a] } else { &hi[a - d - 1] }, if b < d { &lo[b] } else { &hi[b - d - 1] })
}
#[inline(always)]
fn r3(regs: &mut [Row], d: usize, a: usize, b: usize, c: usize) -> (&mut Row, &Row, &Row, &Row) {
    let (lo, rest) = regs.split_at_mut(d);
    let (dm, hi) = rest.split_at_mut(1);
    (&mut dm[0], if a < d { &lo[a] } else { &hi[a - d - 1] }, if b < d { &lo[b] } else { &hi[b - d - 1] }, if c < d { &lo[c] } else { &hi[c - d - 1] })
}

// Each kind of loop is a function of its own, so that the compiler knows the row written is
// not one of the rows read (they are its parameters) and turns the loop into the
// processor's four-at-a-time instructions.
#[inline(never)]
fn row_f1<F: Fn(f32) -> f32>(d: &mut Row, a: &Row, e: F) {
    for i in 0..L {
        d[i] = e(f32::from_bits(a[i])).to_bits();
    }
}
#[inline(never)]
fn row_f2<F: Fn(f32, f32) -> f32>(d: &mut Row, a: &Row, b: &Row, e: F) {
    for i in 0..L {
        d[i] = e(f32::from_bits(a[i]), f32::from_bits(b[i])).to_bits();
    }
}
#[inline(never)]
fn row_f3<F: Fn(f32, f32, f32) -> f32>(d: &mut Row, a: &Row, b: &Row, c: &Row, e: F) {
    for i in 0..L {
        d[i] = e(f32::from_bits(a[i]), f32::from_bits(b[i]), f32::from_bits(c[i])).to_bits();
    }
}
#[inline(never)]
fn row_c2<F: Fn(f32, f32) -> bool>(d: &mut Row, a: &Row, b: &Row, e: F) {
    for i in 0..L {
        d[i] = if e(f32::from_bits(a[i]), f32::from_bits(b[i])) { TRUE } else { 0 };
    }
}
#[inline(never)]
fn row_u1<F: Fn(u32) -> u32>(d: &mut Row, a: &Row, e: F) {
    for i in 0..L {
        d[i] = e(a[i]);
    }
}
#[inline(never)]
fn row_u2<F: Fn(u32, u32) -> u32>(d: &mut Row, a: &Row, b: &Row, e: F) {
    for i in 0..L {
        d[i] = e(a[i], b[i]);
    }
}
#[inline(never)]
fn row_sel(d: &mut Row, a: &Row, b: &Row, c: &Row) {
    for i in 0..L {
        d[i] = (b[i] & a[i]) | (c[i] & !a[i]);
    }
}

macro_rules! f1 {
    ($regs:expr, $op:expr, $e:expr) => {{
        let (d, a) = r1($regs, $op.d as usize, $op.a as usize);
        row_f1(d, a, $e);
    }};
}
macro_rules! f2 {
    ($regs:expr, $op:expr, $e:expr) => {{
        let (d, a, b) = r2($regs, $op.d as usize, $op.a as usize, $op.b as usize);
        row_f2(d, a, b, $e);
    }};
}
macro_rules! f3 {
    ($regs:expr, $op:expr, $e:expr) => {{
        let (d, a, b, c) = r3($regs, $op.d as usize, $op.a as usize, $op.b as usize, $op.c as usize);
        row_f3(d, a, b, c, $e);
    }};
}
macro_rules! c2 {
    ($regs:expr, $op:expr, $e:expr) => {{
        let (d, a, b) = r2($regs, $op.d as usize, $op.a as usize, $op.b as usize);
        row_c2(d, a, b, $e);
    }};
}
macro_rules! u1 {
    ($regs:expr, $op:expr, $e:expr) => {{
        let (d, a) = r1($regs, $op.d as usize, $op.a as usize);
        row_u1(d, a, $e);
    }};
}
macro_rules! u2 {
    ($regs:expr, $op:expr, $e:expr) => {{
        let (d, a, b) = r2($regs, $op.d as usize, $op.a as usize, $op.b as usize);
        row_u2(d, a, b, $e);
    }};
}

/// Run a program over the 64 places of its registers (inputs already in theirs).
pub fn run(p: &Prog, regs: &mut [Row], tex: &dyn Textures) {
    use Oc::*;
    let ops = &p.ops[..];
    let mut pc = 0usize;
    while pc < ops.len() {
        let op = &ops[pc];
        pc += 1;
        match op.oc {
            Nop => {}
            Skip => {
                let a = &regs[op.a as usize];
                let mut any = 0u32;
                for i in 0..L {
                    any |= a[i];
                }
                if any == 0 {
                    pc = op.d as usize;
                }
            }
            Add => f2!(regs, op, |a: f32, b: f32| a + b),
            Sub => f2!(regs, op, |a: f32, b: f32| a - b),
            Mul => f2!(regs, op, |a: f32, b: f32| a * b),
            Div => f2!(regs, op, |a: f32, b: f32| a / b),
            Min => f2!(regs, op, k_min),
            Max => f2!(regs, op, k_max),
            Mod => f2!(regs, op, k_mod),
            Pow => f2!(regs, op, k_pow),
            Atan2 => f2!(regs, op, k_atan2),
            Step => f2!(regs, op, |a: f32, b: f32| if b < a { 0.0f32 } else { 1.0 }),
            Lt => c2!(regs, op, |a: f32, b: f32| a < b),
            Le => c2!(regs, op, |a: f32, b: f32| a <= b),
            Eq => c2!(regs, op, |a: f32, b: f32| a == b),
            Ne => c2!(regs, op, |a: f32, b: f32| a != b),
            Neg => f1!(regs, op, |a: f32| -a),
            Abs => u1!(regs, op, |a: u32| a & 0x7FFF_FFFF),
            Sign => f1!(regs, op, |a: f32| if a > 0.0 { 1.0f32 } else if a < 0.0 { -1.0 } else { 0.0 }),
            Floor => f1!(regs, op, k_floor),
            Ceil => f1!(regs, op, k_ceil),
            Fract => f1!(regs, op, k_fract),
            Trunc => f1!(regs, op, k_trunc),
            Round => f1!(regs, op, |a: f32| k_floor(a + 0.5)),
            RoundEven => f1!(regs, op, k_rint),
            Sqrt => f1!(regs, op, |a: f32| a.sqrt()),
            Rsqrt => f1!(regs, op, |a: f32| 1.0 / a.sqrt()),
            Sin => f1!(regs, op, k_sin),
            Cos => f1!(regs, op, k_cos),
            Tan => f1!(regs, op, k_tan),
            Asin => f1!(regs, op, k_asin),
            Acos => f1!(regs, op, k_acos),
            Atan => f1!(regs, op, k_atan),
            Exp => f1!(regs, op, k_exp),
            Log => f1!(regs, op, k_log),
            Exp2 => f1!(regs, op, |a: f32| k_exp(a * std::f32::consts::LN_2)),
            Log2 => f1!(regs, op, |a: f32| k_log(a) * std::f32::consts::LOG2_E),
            Sinh => f1!(regs, op, k_sinh),
            Cosh => f1!(regs, op, k_cosh),
            Tanh => f1!(regs, op, k_tanh),
            IsNan => u1!(regs, op, |a: u32| m(f(a) != f(a))),
            IsInf => u1!(regs, op, |a: u32| m(f(a).abs() == f32::INFINITY)),
            Clamp => f3!(regs, op, k_clamp),
            Mix => f3!(regs, op, |a: f32, b: f32, c: f32| a * (1.0 - c) + b * c),
            Smooth => f3!(regs, op, k_smooth),
            Sel => {
                let (d, a, b, c) = r3(regs, op.d as usize, op.a as usize, op.b as usize, op.c as usize);
                row_sel(d, a, b, c);
            }
            IAdd => u2!(regs, op, |a: u32, b: u32| a.wrapping_add(b)),
            ISub => u2!(regs, op, |a: u32, b: u32| a.wrapping_sub(b)),
            IMul => u2!(regs, op, |a: u32, b: u32| a.wrapping_mul(b)),
            IDiv | IMod | UDiv | UMod | IMin | IMax | UMin | UMax | ILt | ILe | ULt | ULe | Shl | Sar | Shr => {
                let oc = op.oc;
                u2!(regs, op, |a: u32, b: u32| fold(oc, a, b, 0))
            }
            INeg | IAbs | ISign | I2F | U2F | F2I | F2U => {
                let oc = op.oc;
                u1!(regs, op, |a: u32| fold(oc, a, 0, 0))
            }
            IEq => u2!(regs, op, |a: u32, b: u32| m(a == b)),
            INe => u2!(regs, op, |a: u32, b: u32| m(a != b)),
            And => u2!(regs, op, |a: u32, b: u32| a & b),
            Or => u2!(regs, op, |a: u32, b: u32| a | b),
            Xor => u2!(regs, op, |a: u32, b: u32| a ^ b),
            Not => u1!(regs, op, |a: u32| !a),
            B2F => u1!(regs, op, |a: u32| a & 0x3F80_0000),
            B2I => u1!(regs, op, |a: u32| a & 1),
            F2B => u1!(regs, op, |a: u32| m(f(a) != 0.0)),
            I2B => u1!(regs, op, |a: u32| m(a != 0)),
            Dfdx => {
                // the 64 are 16 squares of 2 by 2 pixels: left, right, left below, right below
                let (d, a) = r1(regs, op.d as usize, op.a as usize);
                for q in 0..L / 4 {
                    let (t, b) = (f(a[q * 4 + 1]) - f(a[q * 4]), f(a[q * 4 + 3]) - f(a[q * 4 + 2]));
                    d[q * 4] = t.to_bits();
                    d[q * 4 + 1] = t.to_bits();
                    d[q * 4 + 2] = b.to_bits();
                    d[q * 4 + 3] = b.to_bits();
                }
            }
            Dfdy => {
                let (d, a) = r1(regs, op.d as usize, op.a as usize);
                for q in 0..L / 4 {
                    // the canvas counts its rows upward: the lower row of the square is y - 1
                    let (l, r) = (f(a[q * 4]) - f(a[q * 4 + 2]), f(a[q * 4 + 1]) - f(a[q * 4 + 3]));
                    d[q * 4] = l.to_bits();
                    d[q * 4 + 2] = l.to_bits();
                    d[q * 4 + 1] = r.to_bits();
                    d[q * 4 + 3] = r.to_bits();
                }
            }
            Tex => {
                let (d, a, b) = r2(regs, op.d as usize, op.a as usize, op.b as usize);
                let (unit, ch) = (op.c >> 2, (op.c & 3) as usize);
                for i in 0..L {
                    d[i] = tex.sample(unit, f(a[i]), f(b[i]), ch).to_bits();
                }
            }
            TexI => {
                let (d, a, b) = r2(regs, op.d as usize, op.a as usize, op.b as usize);
                let (unit, ch) = (op.c >> 2, (op.c & 3) as usize);
                for i in 0..L {
                    d[i] = tex.fetch(unit, a[i] as i32, b[i] as i32, ch).to_bits();
                }
            }
            TexSize => {
                let (w, h) = tex.size(op.c >> 1);
                let v = if op.c & 1 == 0 { w } else { h } as u32;
                regs[op.d as usize] = [v; L];
            }
        }
    }
}

// ------------------------------------------------------------- working a shader through once

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Atom {
    K(u32),
    R(u32),
}
use Atom::{K, R};
const K0: Atom = K(0);
const KT: Atom = K(TRUE);

/// A value while a shader is worked through: its numbers, each a constant or a register.
#[derive(Clone)]
pub struct Val {
    n: usize,
    a: [Atom; 16],
    big: Vec<Atom>,
}

impl Val {
    fn new(s: &[Atom]) -> Val {
        let mut v = Val { n: s.len(), a: [K0; 16], big: Vec::new() };
        if s.len() <= 16 {
            v.a[..s.len()].copy_from_slice(s);
        } else {
            v.big = s.to_vec();
        }
        v
    }
    fn one(a: Atom) -> Val {
        let mut v = Val { n: 1, a: [K0; 16], big: Vec::new() };
        v.a[0] = a;
        v
    }
    fn none() -> Val {
        Val { n: 0, a: [K0; 16], big: Vec::new() }
    }
    fn s(&self) -> &[Atom] {
        if self.n <= 16 { &self.a[..self.n] } else { &self.big[..] }
    }
    fn at(&self, i: usize) -> Atom {
        let s = self.s();
        if s.is_empty() { K0 } else { s[i.min(s.len() - 1)] }
    }
}

struct Frame {
    flag: u32,
    ret_base: u32,
    /// (break's flag, continue's flag: none for a switch)
    loops: Vec<(u32, Option<u32>)>,
}

/// What working a shader through needs to know of the draw.
pub struct Spec<'a> {
    pub sh: &'a Shader,
    /// every slot's number where the slot is a uniform's (the other slots are not read)
    pub uniforms: &'a [u32],
    /// what differs per vertex or pixel: (the first slot, how many, the first input number)
    pub inputs: &'a [(u32, u32, u32)],
    pub n_inputs: u32,
    /// the slots whose final values are wanted, in order
    pub outputs: &'a [u32],
}

pub struct Ev<'a> {
    sh: &'a Shader,
    env: Vec<Atom>,
    born: Vec<u16>,
    stamp: Vec<u32>,
    pos: Vec<u32>,
    gen: u32,
    journals: Vec<Vec<(u32, Atom)>>,
    ops: Vec<Op>,
    /// each register's defining operation (u32::MAX: an input or a constant)
    def: Vec<u32>,
    consts: Vec<(u32, u32)>,
    table: Vec<(Key, u32, u32)>,
    scope_open: Vec<bool>,
    scopes: Vec<u32>,
    frames: Vec<Frame>,
    depth: u32,
    err: Option<String>,
    notes: Vec<String>,
    /// the turns its loops have taken so far
    spins: usize,
}

/// What an operation is known by: itself and what it reads (a constant: its bits).
type Key = (u32, u32, u32, u32);

#[inline(always)]
fn hash_of(k: &Key) -> usize {
    let mut h = (k.0 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (k.1 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    h = (h ^ (h >> 29)).wrapping_mul(0x1656_67B1_9E37_79F9) ^ ((k.2 as u64) << 32 | k.3 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (h ^ (h >> 32)) as usize
}

const EMPTY: Key = (u32::MAX, 0, 0, 0);

/// Work a shader through for one draw. The program, or why it cannot be run.
pub fn specialise(sp: &Spec) -> Result<Prog, String> {
    let sh = sp.sh;
    let n = sh.nslots as usize;
    let mut ev = Ev {
        sh,
        env: vec![K0; n],
        born: vec![0; n],
        stamp: vec![0; n],
        pos: vec![0; n],
        gen: 0,
        journals: Vec::new(),
        ops: Vec::with_capacity(1024),
        def: vec![u32::MAX; sp.n_inputs as usize],
        consts: Vec::new(),
        table: vec![(EMPTY, 0, 0); 4096],
        scope_open: vec![true],
        scopes: vec![0],
        frames: Vec::new(),
        depth: 0,
        err: None,
        notes: Vec::new(),
        spins: 0,
    };
    for u in sh.uniforms.iter() {
        let k = sh.scalars(&u.ty);
        for i in 0..k {
            let s = u.base as usize + i;
            ev.env[s] = K(sp.uniforms.get(s).copied().unwrap_or(0));
        }
    }
    for &(slot, count, first) in sp.inputs {
        for i in 0..count {
            ev.env[(slot + i) as usize] = R(first + i);
        }
    }
    for s in sh.globals_init.iter() {
        ev.stmt(s);
    }
    let main = &sh.funcs[sh.main];
    ev.frames.push(Frame { flag: main.flag, ret_base: main.ret_base, loops: Vec::new() });
    if let Some(b) = &main.body {
        ev.stmt(b);
    }
    ev.frames.pop();
    if let Some(e) = ev.err.take() {
        return Err(e);
    }
    let outs: Vec<Atom> = sp.outputs.iter().map(|s| ev.env[*s as usize]).collect();
    Ok(ev.finish(&outs, sp.n_inputs))
}

impl<'a> Ev<'a> {
    fn fail(&mut self, msg: &str) {
        if self.err.is_none() {
            self.err = Some(msg.to_string());
        }
    }

    // ---- registers and operations

    fn new_reg(&mut self, def: u32) -> u32 {
        self.def.push(def);
        (self.def.len() - 1) as u32
    }

    fn lookup(&mut self, key: Key) -> Option<u32> {
        let mask = self.table.len() - 1;
        let mut i = hash_of(&key) & mask;
        loop {
            let (k, reg, scope) = self.table[i];
            if k == EMPTY {
                return None;
            }
            if k == key {
                return if self.scope_open[scope as usize] { Some(reg) } else { None };
            }
            i = (i + 1) & mask;
        }
    }

    fn remember(&mut self, key: Key, reg: u32, scope: u32) {
        if self.def.len() * 2 > self.table.len() {
            let old = std::mem::take(&mut self.table);
            self.table = vec![(EMPTY, 0, 0); old.len() * 4];
            for (k, r, s) in old {
                if k != EMPTY && self.scope_open[s as usize] {
                    self.put(k, r, s);
                }
            }
        }
        self.put(key, reg, scope);
    }

    fn put(&mut self, key: Key, reg: u32, scope: u32) {
        let mask = self.table.len() - 1;
        let mut i = hash_of(&key) & mask;
        loop {
            let k = self.table[i].0;
            if k == EMPTY || k == key {
                self.table[i] = (key, reg, scope);
                return;
            }
            i = (i + 1) & mask;
        }
    }

    /// The register that holds a constant.
    fn kreg(&mut self, bits: u32) -> u32 {
        let key: Key = (0xFFFF, bits, 0, 0);
        if let Some(r) = self.lookup(key) {
            return r;
        }
        let r = self.new_reg(u32::MAX);
        self.consts.push((r, bits));
        self.remember(key, r, 0);
        r
    }

    fn reg(&mut self, a: Atom) -> u32 {
        match a {
            R(r) => r,
            K(b) => self.kreg(b),
        }
    }

    /// The operation that made a register, when one did.
    fn made_by(&self, a: Atom) -> Option<Op> {
        match a {
            R(r) => match self.def[r as usize] {
                u32::MAX => None,
                i => Some(self.ops[i as usize]),
            },
            _ => None,
        }
    }

    fn emit(&mut self, oc: Oc, a: Atom, b: Atom, c: Atom) -> Atom {
        use Oc::*;
        let n = arity(oc);
        if matches!(oc, Dfdx | Dfdy) && matches!(a, K(_)) {
            return K0;
        }
        if let (K(x), true) = (a, n >= 1 && !matches!(oc, Tex | TexI)) {
            let y = match b {
                K(y) => Some(y),
                _ if n < 2 => Some(0),
                _ => None,
            };
            let z = match c {
                K(z) => Some(z),
                _ if n < 3 => Some(0),
                _ => None,
            };
            if let (Some(y), Some(z)) = (y, z) {
                return K(fold(oc, x, y, z));
            }
        }
        // the cases that need no operation
        let one = 1.0f32.to_bits();
        match oc {
            Add => {
                if a == K0 {
                    return b;
                }
                if b == K0 {
                    return a;
                }
            }
            Sub if b == K0 => return a,
            Mul => {
                if a == K(one) {
                    return b;
                }
                if b == K(one) {
                    return a;
                }
                if a == K0 || b == K0 {
                    return K0;
                }
            }
            Div if b == K(one) => return a,
            IAdd | Or | Xor => {
                if a == K0 {
                    return b;
                }
                if b == K0 {
                    return a;
                }
                if oc == Or && (a == KT || b == KT) {
                    return KT;
                }
                if oc == Or && a == b {
                    return a;
                }
            }
            ISub | Shl | Sar | Shr if b == K0 => return a,
            IMul => {
                if a == K(1) {
                    return b;
                }
                if b == K(1) {
                    return a;
                }
                if a == K0 || b == K0 {
                    return K0;
                }
            }
            And => {
                if a == K0 || b == K0 {
                    return K0;
                }
                if a == KT {
                    return b;
                }
                if b == KT {
                    return a;
                }
                if a == b {
                    return a;
                }
                // (x | y) & x is x
                for (p, q) in [(a, b), (b, a)] {
                    if let Some(o) = self.made_by(p) {
                        if o.oc == Or && (R(o.a) == q || R(o.b) == q) {
                            return q;
                        }
                    }
                }
            }
            Not => {
                if let Some(o) = self.made_by(a) {
                    if o.oc == Not {
                        return R(o.a);
                    }
                }
            }
            Min | Max | IMin | IMax | UMin | UMax if a == b => return a,
            Mix => {
                if c == K0 {
                    return a;
                }
                if c == K(one) {
                    return b;
                }
            }
            Sel => {
                match a {
                    K(0) => return c,
                    K(_) => return b,
                    _ => {}
                }
                if b == c {
                    return b;
                }
                if b == KT && c == K0 {
                    return a;
                }
                if b == K0 && c == KT {
                    return self.emit(Not, a, K0, K0);
                }
                if b == KT {
                    return self.emit(Or, a, c, K0);
                }
                if c == K0 {
                    return self.emit(And, a, b, K0);
                }
                if b == K0 {
                    let na = self.emit(Not, a, K0, K0);
                    return self.emit(And, na, c, K0);
                }
                if c == KT {
                    let na = self.emit(Not, a, K0, K0);
                    return self.emit(Or, na, b, K0);
                }
            }
            _ => {}
        }
        let mut ra = if n >= 1 { self.reg(a) } else { 0 };
        let mut rb = if n >= 2 { self.reg(b) } else { 0 };
        let rc = if n >= 3 {
            self.reg(c)
        } else {
            match c {
                K(v) => v,
                R(v) => v,
            }
        };
        if commutes(oc) && rb < ra {
            std::mem::swap(&mut ra, &mut rb);
        }
        let key: Key = (oc as u32, ra, rb, rc);
        if let Some(r) = self.lookup(key) {
            return R(r);
        }
        if self.ops.len() >= MAX_OPS {
            self.fail("the shader is too long to run here");
            return K0;
        }
        let d = self.new_reg(self.ops.len() as u32);
        self.ops.push(Op { oc, d, a: ra, b: rb, c: rc });
        let scope = self.scopes.last().copied().unwrap_or(0);
        self.remember(key, d, scope);
        R(d)
    }

    fn e1(&mut self, oc: Oc, a: Atom) -> Atom {
        self.emit(oc, a, K0, K0)
    }
    fn e2(&mut self, oc: Oc, a: Atom, b: Atom) -> Atom {
        self.emit(oc, a, b, K0)
    }
    fn not(&mut self, a: Atom) -> Atom {
        self.e1(Oc::Not, a)
    }
    fn or(&mut self, a: Atom, b: Atom) -> Atom {
        self.e2(Oc::Or, a, b)
    }
    fn and(&mut self, a: Atom, b: Atom) -> Atom {
        self.e2(Oc::And, a, b)
    }
    fn sel(&mut self, mk: Atom, a: Atom, b: Atom) -> Atom {
        self.emit(Oc::Sel, mk, a, b)
    }
    fn kf(x: f32) -> Atom {
        K(x.to_bits())
    }

    // ---- slots

    fn set(&mut self, slot: u32, v: Atom) {
        let s = slot as usize;
        let old = self.env[s];
        if old == v {
            return;
        }
        if (self.born[s] as usize) < self.journals.len() {
            if let Some(j) = self.journals.last_mut() {
                j.push((slot, old));
            }
        }
        self.env[s] = v;
    }

    fn begin_skip(&mut self, mk: Atom) -> usize {
        let r = self.reg(mk);
        self.ops.push(Op { oc: Oc::Skip, d: 0, a: r, b: 0, c: 0 });
        self.scope_open.push(true);
        self.scopes.push((self.scope_open.len() - 1) as u32);
        self.ops.len() - 1
    }

    fn end_skip(&mut self, at: usize) {
        let sc = self.scopes.pop().unwrap_or(0);
        self.scope_open[sc as usize] = false;
        if self.ops.len() - at - 1 < SKIP_MIN {
            self.ops[at].oc = Oc::Nop;
        } else {
            self.ops[at].d = self.ops.len() as u32;
        }
    }

    /// Run f for the places the mask is set. What it changed: (slot, before, after); the
    /// slots are put back as they were.
    fn branch<F: FnOnce(&mut Self)>(&mut self, mk: Atom, f: F) -> Vec<(u32, Atom, Atom)> {
        self.journals.push(Vec::new());
        let at = self.begin_skip(mk);
        f(self);
        self.end_skip(at);
        let j = self.journals.pop().unwrap_or_default();
        self.gen += 1;
        let mut ch: Vec<(u32, Atom, Atom)> = Vec::with_capacity(j.len());
        for &(slot, old) in j.iter().rev() {
            let s = slot as usize;
            if self.stamp[s] != self.gen {
                self.stamp[s] = self.gen;
                self.pos[s] = ch.len() as u32;
                ch.push((slot, old, self.env[s]));
            } else {
                ch[self.pos[s] as usize].1 = old;
            }
            self.env[s] = old;
        }
        ch
    }

    /// Run f only for the places the mask is set: what it changes, changes there.
    fn guard<F: FnOnce(&mut Self)>(&mut self, mk: Atom, f: F) {
        match mk {
            K(0) => {}
            K(_) => f(self),
            R(_) => {
                let ch = self.branch(mk, f);
                for (slot, old, v) in ch {
                    let nv = self.sel(mk, v, old);
                    self.set(slot, nv);
                }
            }
        }
    }

    fn if_var(&mut self, mk: Atom, a: &S, b: Option<&S>) {
        let cha = self.branch(mk, |ev| ev.stmt(a));
        let chb = match b {
            Some(b) => {
                let nm = self.not(mk);
                self.branch(nm, |ev| ev.stmt(b))
            }
            None => Vec::new(),
        };
        self.gen += 1;
        for (i, c) in chb.iter().enumerate() {
            self.stamp[c.0 as usize] = self.gen;
            self.pos[c.0 as usize] = i as u32;
        }
        let mut used = vec![false; chb.len()];
        for (slot, old, va) in cha {
            let s = slot as usize;
            let vb = if self.stamp[s] == self.gen {
                used[self.pos[s] as usize] = true;
                chb[self.pos[s] as usize].2
            } else {
                old
            };
            let nv = self.sel(mk, va, vb);
            self.set(slot, nv);
        }
        for (i, (slot, old, vb)) in chb.into_iter().enumerate() {
            if !used[i] {
                let nv = self.sel(mk, old, vb);
                self.set(slot, nv);
            }
        }
    }

    // ---- statements

    /// Whether a return, break or continue was met: no, yes, or for some of the 64.
    fn escape(&mut self) -> Atom {
        let Some(f) = self.frames.last() else { return K0 };
        let mut flags = [f.flag, u32::MAX, u32::MAX];
        if let Some((b, c)) = f.loops.last() {
            flags[1] = *b;
            flags[2] = match c {
                Some(c) => *c,
                None => f.loops.iter().rev().find_map(|l| l.1).unwrap_or(u32::MAX),
            };
        }
        let mut e = K0;
        for s in flags {
            if s != u32::MAX {
                let v = self.env[s as usize];
                e = self.or(e, v);
            }
        }
        e
    }

    /// The flags an escape is read from, cleared (inside a part run only where none is set).
    fn clear_escapes(&mut self) {
        let Some(f) = self.frames.last() else { return };
        let mut flags = vec![f.flag];
        if let Some((b, c)) = f.loops.last() {
            flags.push(*b);
            if let Some(c) = c.or_else(|| f.loops.iter().rev().find_map(|l| l.1)) {
                flags.push(c);
            }
        }
        for s in flags {
            self.set(s, K0);
        }
    }

    fn block(&mut self, v: &[S]) {
        for (i, s) in v.iter().enumerate() {
            self.stmt(s);
            if self.err.is_some() {
                return;
            }
            match self.escape() {
                K(0) => {}
                K(_) => return,
                e => {
                    if i + 1 < v.len() {
                        let on = self.not(e);
                        let rest = &v[i + 1..];
                        self.guard(on, |ev| {
                            ev.clear_escapes();
                            ev.block(rest);
                        });
                    }
                    return;
                }
            }
        }
    }

    fn stmt(&mut self, s: &S) {
        if self.err.is_some() {
            return;
        }
        match s {
            S::Nop => {}
            S::Expr(x) => {
                self.x(x);
            }
            S::Decl(base, n, init) => {
                let v = init.as_ref().map(|x| self.x(x));
                let d = self.journals.len() as u16;
                for i in 0..*n as usize {
                    let s = *base as usize + i;
                    self.born[s] = d;
                    self.env[s] = match &v {
                        Some(v) => v.at(i),
                        None => K0,
                    };
                }
            }
            S::Block(v) => self.block(v),
            S::If(c, a, b) => {
                let cv = self.x(c).at(0);
                match cv {
                    K(0) => {
                        if let Some(b) = b {
                            self.stmt(b)
                        }
                    }
                    K(_) => self.stmt(a),
                    mk => self.if_var(mk, a, b.as_deref()),
                }
            }
            S::Loop(l) => self.do_loop(l),
            S::Return(x) => {
                let (flag, rb) = match self.frames.last() {
                    Some(f) => (f.flag, f.ret_base),
                    None => return,
                };
                if let Some(x) = x {
                    let v = self.x(x);
                    for (i, a) in v.s().iter().enumerate() {
                        self.set(rb + i as u32, *a);
                    }
                }
                self.set(flag, KT);
            }
            S::Break(slot) | S::Continue(slot) => self.set(*slot, KT),
            S::Discard => {
                let d = self.sh.dead;
                self.set(d, KT);
            }
            S::Switch(sw) => self.do_switch(sw),
        }
    }

    fn do_loop(&mut self, l: &LoopS) {
        if let Some(i) = &l.init {
            self.stmt(i);
        }
        self.set(l.brk, K0);
        self.set(l.cont, K0);
        let flag = match self.frames.last_mut() {
            Some(f) => {
                f.loops.push((l.brk, Some(l.cont)));
                f.flag
            }
            None => return,
        };
        let mut turns = 0usize;
        // the turns worked through without knowing whether any pixel is still in the loop
        let mut blind = 0usize;
        loop {
            if self.err.is_some() {
                break;
            }
            let mut known = true;
            if !l.post_test || turns > 0 {
                if let Some(c) = &l.cond {
                    match self.x(c).at(0) {
                        K(0) => break,
                        K(_) => {}
                        cv => {
                            // those the test fails for have left the loop
                            known = false;
                            let out = self.not(cv);
                            let b = self.env[l.brk as usize];
                            let b = self.or(b, out);
                            self.set(l.brk, b);
                        }
                    }
                }
            }
            let (b, r) = (self.env[l.brk as usize], self.env[flag as usize]);
            let gone = self.or(b, r);
            match self.not(gone) {
                K(0) => break,
                K(_) => {
                    self.set(l.cont, K0);
                    self.stmt(&l.body);
                    let (b, r) = (self.env[l.brk as usize], self.env[flag as usize]);
                    let gone = self.or(b, r);
                    match gone {
                        K(0) => {
                            if let Some(st) = &l.step {
                                self.x(st);
                            }
                        }
                        K(_) => break,
                        g => {
                            if let Some(st) = &l.step {
                                if l.free_step {
                                    self.x(st);
                                } else {
                                    let on = self.not(g);
                                    self.guard(on, |ev| {
                                        ev.x(st);
                                    });
                                }
                            }
                        }
                    }
                }
                on => {
                    // some have left: this turn runs for the rest
                    known = false;
                    let free = l.free_step;
                    self.guard(on, |ev| {
                        ev.set(l.brk, K0);
                        ev.set(flag, K0);
                        ev.set(l.cont, K0);
                        ev.stmt(&l.body);
                        if !free {
                            if let Some(st) = &l.step {
                                let (b, r) = (ev.env[l.brk as usize], ev.env[flag as usize]);
                                let g = ev.or(b, r);
                                let on2 = ev.not(g);
                                ev.guard(on2, |e2| {
                                    e2.x(st);
                                });
                            }
                        }
                    });
                    if free {
                        if let Some(st) = &l.step {
                            self.x(st);
                        }
                    }
                }
            }
            turns += 1;
            self.spins += 1;
            if self.spins > MAX_SPINS {
                self.fail("the shader's loops run too long to work through");
                break;
            }
            if !known {
                blind += 1;
                if blind >= MAX_TURNS {
                    self.notes.push(format!("a loop whose length depends on the pixel is worked through {} turns at most", MAX_TURNS));
                    break;
                }
            }
        }
        if let Some(f) = self.frames.last_mut() {
            f.loops.pop();
        }
    }

    fn do_switch(&mut self, sw: &SwitchS) {
        let sel = self.x(&sw.sel).at(0);
        self.set(sw.brk, K0);
        self.set(sw.on, K0);
        if let Some(f) = self.frames.last_mut() {
            f.loops.push((sw.brk, None));
        }
        // which case each of the 64 starts at: its own label, or the default when none is its
        let mut any = K0;
        let mut hits: Vec<(usize, Atom)> = Vec::new();
        for (label, at) in sw.cases.iter() {
            if let Some(v) = label {
                let h = self.e2(Oc::IEq, sel, K(*v as u32));
                any = self.or(any, h);
                hits.push((*at, h));
            }
        }
        let none = self.not(any);
        for (label, at) in sw.cases.iter() {
            if label.is_none() {
                hits.push((*at, none));
            }
        }
        for i in 0..=sw.body.len() {
            // a case that starts here switches its pixels on
            for (at, h) in hits.iter() {
                if *at == i {
                    let on = self.env[sw.on as usize];
                    let on = self.or(on, *h);
                    self.set(sw.on, on);
                }
            }
            if i == sw.body.len() || self.err.is_some() {
                break;
            }
            let on = self.env[sw.on as usize];
            let esc = self.escape();
            let stop = self.not(esc);
            let run = self.and(on, stop);
            let st = &sw.body[i];
            self.guard(run, |ev| {
                ev.clear_escapes();
                ev.stmt(st);
            });
        }
        if let Some(f) = self.frames.last_mut() {
            f.loops.pop();
        }
    }

    // ---- places

    /// The slots a place names: one list when every index in it is known, else a list for
    /// each index it might be, with the mask of the pixels it is that for.
    fn place(&mut self, p: &Pl) -> Vec<(Atom, Vec<u32>)> {
        match &p.k {
            PK::Var(b) => {
                let n = self.sh.scalars(&p.ty) as u32;
                vec![(KT, (*b..*b + n).collect())]
            }
            PK::Pick(q, offs) => {
                let mut alts = self.place(q);
                for a in alts.iter_mut() {
                    a.1 = offs.iter().map(|o| a.1[(*o as usize).min(a.1.len() - 1)]).collect();
                }
                alts
            }
            PK::Index(q, ix) => {
                let alts = self.place(q);
                let en = self.sh.scalars(&p.ty);
                let iv = self.x(ix).at(0);
                let mut out = Vec::new();
                for (mk, slots) in alts {
                    let count = slots.len() / en.max(1);
                    match iv {
                        K(k) => {
                            let k = (k as usize).min(count.saturating_sub(1));
                            out.push((mk, slots[k * en..(k + 1) * en].to_vec()));
                        }
                        _ => {
                            for k in 0..count {
                                let h = self.e2(Oc::IEq, iv, K(k as u32));
                                let h = self.and(mk, h);
                                out.push((h, slots[k * en..(k + 1) * en].to_vec()));
                            }
                        }
                    }
                }
                out
            }
        }
    }

    fn load(&mut self, p: &Pl) -> Val {
        let alts = self.place(p);
        let n = self.sh.scalars(&p.ty);
        let mut v: Vec<Atom> = vec![K0; n];
        for (mk, slots) in alts {
            for i in 0..n.min(slots.len()) {
                let cur = self.env[slots[i] as usize];
                v[i] = self.sel(mk, cur, v[i]);
            }
        }
        Val::new(&v)
    }

    fn store(&mut self, p: &Pl, val: &Val) {
        let alts = self.place(p);
        for (mk, slots) in alts {
            for (i, s) in slots.iter().enumerate() {
                let cur = self.env[*s as usize];
                let nv = self.sel(mk, val.at(i), cur);
                self.set(*s, nv);
            }
        }
    }

    // ---- values

    fn x(&mut self, x: &X) -> Val {
        if self.err.is_some() {
            return Val::new(&vec![K0; self.sh.scalars(&x.ty)]);
        }
        match &x.k {
            XK::K(v) => {
                let a: Vec<Atom> = v.iter().map(|b| K(*b)).collect();
                Val::new(&a)
            }
            XK::Var(base) => {
                let n = self.sh.scalars(&x.ty);
                Val::new(&self.env[*base as usize..*base as usize + n])
            }
            XK::Pick(a, offs) => {
                let v = self.x(a);
                let p: Vec<Atom> = offs.iter().map(|o| v.at(*o as usize)).collect();
                Val::new(&p)
            }
            XK::Index(a, ix) => {
                let en = self.sh.scalars(&x.ty);
                let iv = self.x(ix).at(0);
                // an element of a variable by a known index: read where it is
                if let (XK::Var(base), K(k)) = (&a.k, iv) {
                    let count = self.sh.scalars(&a.ty) / en.max(1);
                    let k = (k as usize).min(count.saturating_sub(1));
                    let s = *base as usize + k * en;
                    return Val::new(&self.env[s..s + en]);
                }
                let v = self.x(a);
                let count = v.s().len() / en.max(1);
                match iv {
                    K(k) => {
                        let k = (k as usize).min(count.saturating_sub(1));
                        Val::new(&v.s()[k * en..(k + 1) * en])
                    }
                    _ => {
                        let mut out: Vec<Atom> = v.s()[..en].to_vec();
                        for k in 1..count {
                            let h = self.e2(Oc::IEq, iv, K(k as u32));
                            for i in 0..en {
                                out[i] = self.sel(h, v.s()[k * en + i], out[i]);
                            }
                        }
                        Val::new(&out)
                    }
                }
            }
            XK::Ctor(args) => self.ctor(&x.ty, args),
            XK::Un(op, a) => {
                let v = self.x(a);
                let b = base_of(&a.ty).unwrap_or(B::Float);
                let oc = match (op, b) {
                    (Uop::Neg, B::Float) => Oc::Neg,
                    (Uop::Neg, _) => Oc::INeg,
                    _ => Oc::Not,
                };
                let r: Vec<Atom> = v.s().iter().map(|a| self.e1(oc, *a)).collect();
                Val::new(&r)
            }
            XK::Bin(op, a, b) => self.bin(*op, a, b, &x.ty),
            XK::LAnd(a, b) | XK::LOr(a, b) => {
                let and = matches!(x.k, XK::LAnd(_, _));
                let av = self.x(a).at(0);
                match av {
                    K(k) => {
                        if (k != 0) == and {
                            self.x(b)
                        } else {
                            Val::one(av)
                        }
                    }
                    _ => {
                        if has_effects(b) {
                            // the right side is worked out only where the left asks for it
                            let on = if and { av } else { self.not(av) };
                            let mut bv = K0;
                            let ch = self.branch(on, |ev| bv = ev.x(b).at(0));
                            for (slot, old, v) in ch {
                                let nv = self.sel(on, v, old);
                                self.set(slot, nv);
                            }
                            Val::one(if and { self.and(av, bv) } else { self.or(av, bv) })
                        } else {
                            let bv = self.x(b).at(0);
                            Val::one(if and { self.and(av, bv) } else { self.or(av, bv) })
                        }
                    }
                }
            }
            XK::Cond(c, a, b) => {
                let cv = self.x(c).at(0);
                match cv {
                    K(0) => self.x(b),
                    K(_) => self.x(a),
                    _ => {
                        let (va, vb);
                        if has_effects(a) || has_effects(b) {
                            let mut ta = Val::none();
                            let cha = self.branch(cv, |ev| ta = ev.x(a));
                            for (slot, old, v) in cha {
                                let nv = self.sel(cv, v, old);
                                self.set(slot, nv);
                            }
                            let nc = self.not(cv);
                            let mut tb = Val::none();
                            let chb = self.branch(nc, |ev| tb = ev.x(b));
                            for (slot, old, v) in chb {
                                let nv = self.sel(nc, v, old);
                                self.set(slot, nv);
                            }
                            va = ta;
                            vb = tb;
                        } else {
                            va = self.x(a);
                            vb = self.x(b);
                        }
                        let r: Vec<Atom> = (0..va.s().len()).map(|i| self.sel(cv, va.at(i), vb.at(i))).collect();
                        Val::new(&r)
                    }
                }
            }
            XK::Assign(p, v) => {
                let val = self.x(v);
                self.store(p, &val);
                val
            }
            XK::IncDec(p, pre, up) => {
                let old = self.load(p);
                let b = base_of(&p.ty).unwrap_or(B::Float);
                let nv: Vec<Atom> = old
                    .s()
                    .iter()
                    .map(|a| match (b, *up) {
                        (B::Float, true) => self.e2(Oc::Add, *a, Self::kf(1.0)),
                        (B::Float, false) => self.e2(Oc::Sub, *a, Self::kf(1.0)),
                        (_, true) => self.e2(Oc::IAdd, *a, K(1)),
                        (_, false) => self.e2(Oc::ISub, *a, K(1)),
                    })
                    .collect();
                let nv = Val::new(&nv);
                self.store(p, &nv);
                if *pre { nv } else { old }
            }
            XK::Call(fi, args) => self.call(*fi as usize, args),
            XK::Bi(bi, args) => self.builtin(*bi, args, &x.ty),
            XK::Modf(a, p) => {
                let v = self.x(a);
                let whole: Vec<Atom> = v.s().iter().map(|a| self.e1(Oc::Trunc, *a)).collect();
                let part: Vec<Atom> = v.s().iter().zip(whole.iter()).map(|(a, w)| self.e2(Oc::Sub, *a, *w)).collect();
                self.store(p, &Val::new(&whole));
                Val::new(&part)
            }
            XK::Comma(a, b) => {
                self.x(a);
                self.x(b)
            }
        }
    }

    fn call(&mut self, fi: usize, args: &[Arg]) -> Val {
        let sh = self.sh;
        let f = &sh.funcs[fi];
        let body = match &f.body {
            Some(b) => b,
            None => {
                self.fail(&format!("{} is declared and never defined", f.name));
                return Val::new(&vec![K0; sh.scalars(&f.ret)]);
            }
        };
        if self.depth > 64 {
            self.fail("functions call each other too deep");
            return Val::new(&vec![K0; sh.scalars(&f.ret)]);
        }
        let mut vals: Vec<Val> = Vec::with_capacity(args.len());
        for a in args {
            vals.push(match a {
                Arg::In(x) => self.x(x),
                Arg::InOut(p) => self.load(p),
                Arg::Out(_) => Val::none(),
            });
        }
        // the function's own slots are new with this call: what is written to them is not
        // something a branch around the call must undo
        let d = self.journals.len() as u16;
        for s in f.lo..f.hi {
            self.born[s as usize] = d;
        }
        for (p, v) in f.params.iter().zip(vals.iter()) {
            let n = sh.scalars(&p.ty);
            for i in 0..n {
                self.env[p.base as usize + i] = if v.n == 0 { K0 } else { v.at(i) };
            }
        }
        self.env[f.flag as usize] = K0;
        self.frames.push(Frame { flag: f.flag, ret_base: f.ret_base, loops: Vec::new() });
        self.depth += 1;
        self.stmt(body);
        self.depth -= 1;
        self.frames.pop();
        for (p, a) in f.params.iter().zip(args.iter()) {
            if let Arg::Out(pl) | Arg::InOut(pl) = a {
                let n = sh.scalars(&p.ty);
                let v = Val::new(&self.env[p.base as usize..p.base as usize + n]);
                self.store(pl, &v);
            }
        }
        let n = sh.scalars(&f.ret);
        Val::new(&self.env[f.ret_base as usize..f.ret_base as usize + n])
    }

    /// A number of one kind as another.
    fn conv(&mut self, a: Atom, from: B, to: B) -> Atom {
        match (from, to) {
            (B::Int, B::Float) => self.e1(Oc::I2F, a),
            (B::UInt, B::Float) => self.e1(Oc::U2F, a),
            (B::Bool, B::Float) => self.e1(Oc::B2F, a),
            (B::Float, B::Int) => self.e1(Oc::F2I, a),
            (B::Float, B::UInt) => self.e1(Oc::F2U, a),
            (B::Bool, B::Int) | (B::Bool, B::UInt) => self.e1(Oc::B2I, a),
            (B::Float, B::Bool) => self.e1(Oc::F2B, a),
            (B::Int, B::Bool) | (B::UInt, B::Bool) => self.e1(Oc::I2B, a),
            _ => a,
        }
    }

    fn ctor(&mut self, ty: &Ty, args: &[X]) -> Val {
        match ty {
            Ty::Struct(_) | Ty::Array(_, _) => {
                let mut out = Vec::new();
                for a in args {
                    out.extend_from_slice(self.x(a).s());
                }
                Val::new(&out)
            }
            Ty::M(c, r) if args.len() == 1 && matches!(args[0].ty, Ty::M(_, _)) => {
                // a matrix from a matrix: what overlaps, and the identity elsewhere
                let (sc, sr) = match args[0].ty {
                    Ty::M(a, b) => (a as usize, b as usize),
                    _ => (0, 0),
                };
                let v = self.x(&args[0]);
                let mut out = Vec::new();
                for col in 0..*c as usize {
                    for row in 0..*r as usize {
                        out.push(if col < sc && row < sr { v.at(col * sr + row) } else if col == row { Self::kf(1.0) } else { Self::kf(0.0) });
                    }
                }
                Val::new(&out)
            }
            _ => {
                let to = base_of(ty).unwrap_or(B::Float);
                let mut flat: Vec<Atom> = Vec::new();
                for a in args {
                    let from = base_of(&a.ty).unwrap_or(B::Float);
                    let v = self.x(a);
                    for at in v.s() {
                        let c = self.conv(*at, from, to);
                        flat.push(c);
                    }
                }
                let single = args.len() == 1 && matches!(args[0].ty, Ty::S(_));
                match ty {
                    Ty::S(_) => Val::one(flat.first().copied().unwrap_or(K0)),
                    Ty::V(_, n) => {
                        if single {
                            Val::new(&vec![flat[0]; *n as usize])
                        } else {
                            flat.resize(*n as usize, K0);
                            Val::new(&flat)
                        }
                    }
                    Ty::M(c, r) => {
                        if single {
                            let mut out = Vec::new();
                            for col in 0..*c {
                                for row in 0..*r {
                                    out.push(if col == row { flat[0] } else { Self::kf(0.0) });
                                }
                            }
                            Val::new(&out)
                        } else {
                            flat.resize((*c as usize) * (*r as usize), K0);
                            Val::new(&flat)
                        }
                    }
                    _ => Val::new(&flat),
                }
            }
        }
    }

    fn arith(&mut self, op: Bop, b: B, x: Atom, y: Atom) -> Atom {
        use Bop::*;
        let oc = match (op, b) {
            (Add, B::Float) => Oc::Add,
            (Sub, B::Float) => Oc::Sub,
            (Mul, B::Float) => Oc::Mul,
            (Div, B::Float) => Oc::Div,
            (Add, _) => Oc::IAdd,
            (Sub, _) => Oc::ISub,
            (Mul, _) => Oc::IMul,
            (Div, B::UInt) => Oc::UDiv,
            (Div, _) => Oc::IDiv,
            (Mod, B::UInt) => Oc::UMod,
            (Mod, _) => Oc::IMod,
            (Shl, _) => Oc::Shl,
            (Shr, B::UInt) => Oc::Shr,
            (Shr, _) => Oc::Sar,
            (BitAnd, _) => Oc::And,
            (BitOr, _) => Oc::Or,
            (BitXor, _) => Oc::Xor,
            _ => Oc::Nop,
        };
        self.e2(oc, x, y)
    }

    fn sum(&mut self, v: &[Atom]) -> Atom {
        let mut s = v[0];
        for a in &v[1..] {
            s = self.e2(Oc::Add, s, *a);
        }
        s
    }

    fn dot(&mut self, a: &[Atom], b: &[Atom]) -> Atom {
        let p: Vec<Atom> = a.iter().zip(b.iter()).map(|(x, y)| self.e2(Oc::Mul, *x, *y)).collect();
        self.sum(&p)
    }

    fn bin(&mut self, op: Bop, a: &X, b: &X, ty: &Ty) -> Val {
        use Bop::*;
        let (va, vb) = (self.x(a), self.x(b));
        let base = base_of(&a.ty).unwrap_or(B::Float);
        match op {
            Eq | Ne => {
                let mut all = KT;
                for i in 0..va.s().len() {
                    let h = self.e2(if base == B::Float { Oc::Eq } else { Oc::IEq }, va.at(i), vb.at(i));
                    all = self.and(all, h);
                }
                Val::one(if op == Eq { all } else { self.not(all) })
            }
            Lt | Gt | Le | Ge => {
                let (x, y) = if matches!(op, Lt | Le) { (va.at(0), vb.at(0)) } else { (vb.at(0), va.at(0)) };
                let strict = matches!(op, Lt | Gt);
                let oc = match (base, strict) {
                    (B::Float, true) => Oc::Lt,
                    (B::Float, false) => Oc::Le,
                    (B::UInt, true) => Oc::ULt,
                    (B::UInt, false) => Oc::ULe,
                    (_, true) => Oc::ILt,
                    (_, false) => Oc::ILe,
                };
                Val::one(self.e2(oc, x, y))
            }
            Mul if matches!((&a.ty, &b.ty), (Ty::M(_, _), Ty::M(_, _)) | (Ty::M(_, _), Ty::V(_, _)) | (Ty::V(_, _), Ty::M(_, _))) => match (&a.ty, &b.ty) {
                (Ty::M(c1, r1), Ty::M(c2, _)) => {
                    let (c1, r1, c2) = (*c1 as usize, *r1 as usize, *c2 as usize);
                    let mut out = Vec::new();
                    for col in 0..c2 {
                        for row in 0..r1 {
                            let x: Vec<Atom> = (0..c1).map(|k| va.at(k * r1 + row)).collect();
                            let y: Vec<Atom> = (0..c1).map(|k| vb.at(col * c1 + k)).collect();
                            out.push(self.dot(&x, &y));
                        }
                    }
                    Val::new(&out)
                }
                (Ty::M(c, r), Ty::V(_, _)) => {
                    let (c, r) = (*c as usize, *r as usize);
                    let mut out = Vec::new();
                    for row in 0..r {
                        let x: Vec<Atom> = (0..c).map(|k| va.at(k * r + row)).collect();
                        out.push(self.dot(&x, vb.s()));
                    }
                    Val::new(&out)
                }
                (_, Ty::M(c, r)) => {
                    let (c, r) = (*c as usize, *r as usize);
                    let mut out = Vec::new();
                    for col in 0..c {
                        let y: Vec<Atom> = (0..r).map(|k| vb.at(col * r + k)).collect();
                        out.push(self.dot(va.s(), &y));
                    }
                    Val::new(&out)
                }
                _ => Val::none(),
            },
            _ => {
                let n = self.sh.scalars(ty);
                let rb = base_of(ty).unwrap_or(B::Float);
                let r: Vec<Atom> = (0..n).map(|i| self.arith(op, rb, va.at(i), vb.at(i))).collect();
                Val::new(&r)
            }
        }
    }

    fn pow(&mut self, a: Atom, b: Atom) -> Atom {
        if let K(k) = b {
            let y = f32::from_bits(k);
            if y == 1.0 {
                return a;
            }
            if y == 2.0 {
                return self.e2(Oc::Mul, a, a);
            }
            if y == 3.0 {
                let s = self.e2(Oc::Mul, a, a);
                return self.e2(Oc::Mul, s, a);
            }
            if y == 4.0 {
                let s = self.e2(Oc::Mul, a, a);
                return self.e2(Oc::Mul, s, s);
            }
            if y == 0.5 {
                return self.e1(Oc::Sqrt, a);
            }
        }
        self.e2(Oc::Pow, a, b)
    }

    fn det(&mut self, mat: &[Atom], n: usize, rows: &[usize], cols: &[usize]) -> Atom {
        if rows.len() == 1 {
            return mat[cols[0] * n + rows[0]];
        }
        let mut total = K0;
        for (j, c) in cols.iter().enumerate() {
            let rest_c: Vec<usize> = cols.iter().copied().filter(|x| x != c).collect();
            let minor = self.det(mat, n, &rows[1..], &rest_c);
            let t = self.e2(Oc::Mul, mat[c * n + rows[0]], minor);
            total = if j % 2 == 0 { self.e2(Oc::Add, total, t) } else { self.e2(Oc::Sub, total, t) };
        }
        total
    }

    fn builtin(&mut self, bi: Bi, args: &[X], ty: &Ty) -> Val {
        use Bi::*;
        let v0 = self.x(&args[0]);
        let v1 = if args.len() > 1 { self.x(&args[1]) } else { Val::none() };
        let v2 = if args.len() > 2 { self.x(&args[2]) } else { Val::none() };
        let n = v0.s().len();
        let base = base_of(&args[0].ty).unwrap_or(B::Float);
        let map1 = |ev: &mut Self, oc: Oc| -> Val {
            let r: Vec<Atom> = v0.s().iter().map(|a| ev.e1(oc, *a)).collect();
            Val::new(&r)
        };
        let map2 = |ev: &mut Self, oc: Oc| -> Val {
            let r: Vec<Atom> = (0..n).map(|i| ev.e2(oc, v0.at(i), v1.at(i))).collect();
            Val::new(&r)
        };
        match bi {
            Radians => {
                let r: Vec<Atom> = v0.s().iter().map(|a| self.e2(Oc::Mul, *a, Self::kf(std::f32::consts::PI / 180.0))).collect();
                Val::new(&r)
            }
            Degrees => {
                let r: Vec<Atom> = v0.s().iter().map(|a| self.e2(Oc::Mul, *a, Self::kf(180.0 / std::f32::consts::PI))).collect();
                Val::new(&r)
            }
            Sin => map1(self, Oc::Sin),
            Cos => map1(self, Oc::Cos),
            Tan => map1(self, Oc::Tan),
            Asin => map1(self, Oc::Asin),
            Acos => map1(self, Oc::Acos),
            Atan => map1(self, Oc::Atan),
            Atan2 => map2(self, Oc::Atan2),
            Sinh => map1(self, Oc::Sinh),
            Cosh => map1(self, Oc::Cosh),
            Tanh => map1(self, Oc::Tanh),
            Asinh | Acosh | Atanh => {
                let r: Vec<Atom> = v0
                    .s()
                    .iter()
                    .map(|a| {
                        let a = *a;
                        let one = Self::kf(1.0);
                        match bi {
                            Asinh => {
                                // sign(x) log(|x| + sqrt(x x + 1))
                                let ab = self.e1(Oc::Abs, a);
                                let sq = self.e2(Oc::Mul, a, a);
                                let sq = self.e2(Oc::Add, sq, one);
                                let sq = self.e1(Oc::Sqrt, sq);
                                let s = self.e2(Oc::Add, ab, sq);
                                let l = self.e1(Oc::Log, s);
                                let sg = self.e1(Oc::Sign, a);
                                self.e2(Oc::Mul, sg, l)
                            }
                            Acosh => {
                                let sq = self.e2(Oc::Mul, a, a);
                                let sq = self.e2(Oc::Sub, sq, one);
                                let sq = self.e1(Oc::Sqrt, sq);
                                let s = self.e2(Oc::Add, a, sq);
                                self.e1(Oc::Log, s)
                            }
                            _ => {
                                let p = self.e2(Oc::Add, one, a);
                                let q = self.e2(Oc::Sub, one, a);
                                let d = self.e2(Oc::Div, p, q);
                                let l = self.e1(Oc::Log, d);
                                self.e2(Oc::Mul, l, Self::kf(0.5))
                            }
                        }
                    })
                    .collect();
                Val::new(&r)
            }
            Pow => {
                let r: Vec<Atom> = (0..n).map(|i| self.pow(v0.at(i), v1.at(i))).collect();
                Val::new(&r)
            }
            Exp => map1(self, Oc::Exp),
            Log => map1(self, Oc::Log),
            Exp2 => map1(self, Oc::Exp2),
            Log2 => map1(self, Oc::Log2),
            Sqrt => map1(self, Oc::Sqrt),
            InverseSqrt => map1(self, Oc::Rsqrt),
            Abs => map1(self, if base == B::Float { Oc::Abs } else { Oc::IAbs }),
            Sign => map1(self, if base == B::Float { Oc::Sign } else { Oc::ISign }),
            Floor => map1(self, Oc::Floor),
            Trunc => map1(self, Oc::Trunc),
            Round => map1(self, Oc::Round),
            RoundEven => map1(self, Oc::RoundEven),
            Ceil => map1(self, Oc::Ceil),
            Fract => map1(self, Oc::Fract),
            Mod => map2(self, Oc::Mod),
            Min => map2(self, match base {
                B::Float => Oc::Min,
                B::UInt => Oc::UMin,
                _ => Oc::IMin,
            }),
            Max => map2(self, match base {
                B::Float => Oc::Max,
                B::UInt => Oc::UMax,
                _ => Oc::IMax,
            }),
            Clamp => {
                let r: Vec<Atom> = (0..n)
                    .map(|i| match base {
                        B::Float => self.emit(Oc::Clamp, v0.at(i), v1.at(i), v2.at(i)),
                        B::UInt => {
                            let t = self.e2(Oc::UMax, v0.at(i), v1.at(i));
                            self.e2(Oc::UMin, t, v2.at(i))
                        }
                        _ => {
                            let t = self.e2(Oc::IMax, v0.at(i), v1.at(i));
                            self.e2(Oc::IMin, t, v2.at(i))
                        }
                    })
                    .collect();
                Val::new(&r)
            }
            Mix => {
                let pick = base_of(&args[2].ty) == Some(B::Bool);
                let r: Vec<Atom> = (0..n).map(|i| if pick { self.sel(v2.at(i), v1.at(i), v0.at(i)) } else { self.emit(Oc::Mix, v0.at(i), v1.at(i), v2.at(i)) }).collect();
                Val::new(&r)
            }
            Step => {
                let k = v1.s().len();
                let r: Vec<Atom> = (0..k).map(|i| self.e2(Oc::Step, v0.at(i), v1.at(i))).collect();
                Val::new(&r)
            }
            Smoothstep => {
                let k = v2.s().len();
                let r: Vec<Atom> = (0..k).map(|i| self.emit(Oc::Smooth, v0.at(i), v1.at(i), v2.at(i))).collect();
                Val::new(&r)
            }
            IsNan => map1(self, Oc::IsNan),
            IsInf => map1(self, Oc::IsInf),
            FloatBitsToInt | IntBitsToFloat => v0,
            Length => {
                if n == 1 {
                    return Val::one(self.e1(Oc::Abs, v0.at(0)));
                }
                let d = self.dot(v0.s(), v0.s());
                Val::one(self.e1(Oc::Sqrt, d))
            }
            Distance => {
                let df: Vec<Atom> = (0..n).map(|i| self.e2(Oc::Sub, v0.at(i), v1.at(i))).collect();
                if n == 1 {
                    return Val::one(self.e1(Oc::Abs, df[0]));
                }
                let d = self.dot(&df, &df);
                Val::one(self.e1(Oc::Sqrt, d))
            }
            Dot => Val::one(self.dot(v0.s(), v1.s())),
            Cross => {
                let (a, b) = (v0.s(), v1.s());
                let mut out = Vec::new();
                for (i, j) in [(1, 2), (2, 0), (0, 1)] {
                    let p = self.e2(Oc::Mul, a[i], b[j]);
                    let q = self.e2(Oc::Mul, a[j], b[i]);
                    out.push(self.e2(Oc::Sub, p, q));
                }
                Val::new(&out)
            }
            Normalize => {
                if n == 1 {
                    return Val::one(self.e1(Oc::Sign, v0.at(0)));
                }
                let d = self.dot(v0.s(), v0.s());
                let inv = self.e1(Oc::Rsqrt, d);
                let r: Vec<Atom> = v0.s().iter().map(|a| self.e2(Oc::Mul, *a, inv)).collect();
                Val::new(&r)
            }
            FaceForward => {
                let d = self.dot(v2.s(), v1.s());
                let neg = self.e2(Oc::Lt, d, Self::kf(0.0));
                let r: Vec<Atom> = v0
                    .s()
                    .iter()
                    .map(|a| {
                        let na = self.e1(Oc::Neg, *a);
                        self.sel(neg, *a, na)
                    })
                    .collect();
                Val::new(&r)
            }
            Reflect => {
                let d = self.dot(v1.s(), v0.s());
                let d2 = self.e2(Oc::Mul, d, Self::kf(2.0));
                let r: Vec<Atom> = (0..n)
                    .map(|i| {
                        let t = self.e2(Oc::Mul, d2, v1.at(i));
                        self.e2(Oc::Sub, v0.at(i), t)
                    })
                    .collect();
                Val::new(&r)
            }
            Refract => {
                let eta = v2.at(0);
                let d = self.dot(v1.s(), v0.s());
                let dd = self.e2(Oc::Mul, d, d);
                let t = self.e2(Oc::Sub, Self::kf(1.0), dd);
                let ee = self.e2(Oc::Mul, eta, eta);
                let t = self.e2(Oc::Mul, ee, t);
                let k = self.e2(Oc::Sub, Self::kf(1.0), t);
                let neg = self.e2(Oc::Lt, k, Self::kf(0.0));
                let sq = self.e1(Oc::Sqrt, k);
                let ed = self.e2(Oc::Mul, eta, d);
                let w = self.e2(Oc::Add, ed, sq);
                let r: Vec<Atom> = (0..n)
                    .map(|i| {
                        let p = self.e2(Oc::Mul, eta, v0.at(i));
                        let q = self.e2(Oc::Mul, w, v1.at(i));
                        let v = self.e2(Oc::Sub, p, q);
                        self.sel(neg, Self::kf(0.0), v)
                    })
                    .collect();
                Val::new(&r)
            }
            MatrixCompMult => map2(self, Oc::Mul),
            OuterProduct => {
                // c (the first) down each column, r (the second) across
                let mut out = Vec::new();
                for col in 0..v1.s().len() {
                    for row in 0..n {
                        out.push(self.e2(Oc::Mul, v0.at(row), v1.at(col)));
                    }
                }
                Val::new(&out)
            }
            Transpose => {
                let (c, r) = match args[0].ty {
                    Ty::M(c, r) => (c as usize, r as usize),
                    _ => (1, 1),
                };
                let mut out = Vec::new();
                for col in 0..r {
                    for row in 0..c {
                        out.push(v0.at(row * r + col));
                    }
                }
                Val::new(&out)
            }
            Determinant | Inverse => {
                let k = match args[0].ty {
                    Ty::M(c, _) => c as usize,
                    _ => 1,
                };
                let all: Vec<usize> = (0..k).collect();
                let mat: Vec<Atom> = v0.s().to_vec();
                let det = self.det(&mat, k, &all, &all);
                if bi == Determinant {
                    return Val::one(det);
                }
                let inv = self.e2(Oc::Div, Self::kf(1.0), det);
                let mut out = Vec::new();
                for col in 0..k {
                    for row in 0..k {
                        // the inverse at (row, col) is the cofactor of (col, row) over the determinant
                        let rows: Vec<usize> = all.iter().copied().filter(|x| *x != col).collect();
                        let cols: Vec<usize> = all.iter().copied().filter(|x| *x != row).collect();
                        let minor = if k == 1 { Self::kf(1.0) } else { self.det(&mat, k, &rows, &cols) };
                        let cof = if (row + col) % 2 == 0 { minor } else { self.e1(Oc::Neg, minor) };
                        out.push(self.e2(Oc::Mul, cof, inv));
                    }
                }
                Val::new(&out)
            }
            LessThan | LessThanEqual | GreaterThan | GreaterThanEqual | Equal | NotEqual => {
                let r: Vec<Atom> = (0..n)
                    .map(|i| {
                        let (x, y) = (v0.at(i), v1.at(i));
                        match (bi, base) {
                            (LessThan, B::Float) => self.e2(Oc::Lt, x, y),
                            (LessThanEqual, B::Float) => self.e2(Oc::Le, x, y),
                            (GreaterThan, B::Float) => self.e2(Oc::Lt, y, x),
                            (GreaterThanEqual, B::Float) => self.e2(Oc::Le, y, x),
                            (Equal, B::Float) => self.e2(Oc::Eq, x, y),
                            (NotEqual, B::Float) => self.e2(Oc::Ne, x, y),
                            (LessThan, B::UInt) => self.e2(Oc::ULt, x, y),
                            (LessThanEqual, B::UInt) => self.e2(Oc::ULe, x, y),
                            (GreaterThan, B::UInt) => self.e2(Oc::ULt, y, x),
                            (GreaterThanEqual, B::UInt) => self.e2(Oc::ULe, y, x),
                            (LessThan, _) => self.e2(Oc::ILt, x, y),
                            (LessThanEqual, _) => self.e2(Oc::ILe, x, y),
                            (GreaterThan, _) => self.e2(Oc::ILt, y, x),
                            (GreaterThanEqual, _) => self.e2(Oc::ILe, y, x),
                            (Equal, _) => self.e2(Oc::IEq, x, y),
                            _ => self.e2(Oc::INe, x, y),
                        }
                    })
                    .collect();
                Val::new(&r)
            }
            Any => {
                let mut a = K0;
                for x in v0.s() {
                    a = self.or(a, *x);
                }
                Val::one(a)
            }
            All => {
                let mut a = KT;
                for x in v0.s() {
                    a = self.and(a, *x);
                }
                Val::one(a)
            }
            Not => map1(self, Oc::Not),
            Texture | TextureProj | TexelFetch | TextureOffset | TexelFetchOffset => {
                let unit = match v0.at(0) {
                    K(u) => u,
                    _ => {
                        self.fail("a texture is chosen per pixel: not run here");
                        0
                    }
                };
                let (mut u, mut v) = (v1.at(0), v1.at(1));
                if bi == TextureProj {
                    let w = v1.at(v1.s().len() - 1);
                    u = self.e2(Oc::Div, u, w);
                    v = self.e2(Oc::Div, v, w);
                }
                if bi == TexelFetchOffset {
                    u = self.e2(Oc::IAdd, u, v2.at(0));
                    v = self.e2(Oc::IAdd, v, v2.at(1));
                }
                if bi == TextureOffset {
                    // so many texels along: that part of the texture's size
                    for (i, c) in [&mut u, &mut v].into_iter().enumerate() {
                        let size = self.emit(Oc::TexSize, K0, K0, K(unit * 2 + i as u32));
                        let size = self.e1(Oc::I2F, size);
                        let off = self.e1(Oc::I2F, v2.at(i));
                        let step = self.e2(Oc::Div, off, size);
                        *c = self.e2(Oc::Add, *c, step);
                    }
                }
                let oc = if matches!(bi, TexelFetch | TexelFetchOffset) { Oc::TexI } else { Oc::Tex };
                let r: Vec<Atom> = (0..4).map(|ch| self.emit(oc, u, v, K(unit * 4 + ch))).collect();
                Val::new(&r)
            }
            TextureSize => {
                let unit = match v0.at(0) {
                    K(u) => u,
                    _ => 0,
                };
                let w = self.emit(Oc::TexSize, K0, K0, K(unit * 2));
                let h = self.emit(Oc::TexSize, K0, K0, K(unit * 2 + 1));
                Val::new(&[w, h])
            }
            DFdx => map1(self, Oc::Dfdx),
            DFdy => map1(self, Oc::Dfdy),
            Fwidth => {
                let r: Vec<Atom> = v0
                    .s()
                    .iter()
                    .map(|a| {
                        let x = self.e1(Oc::Dfdx, *a);
                        let y = self.e1(Oc::Dfdy, *a);
                        let (x, y) = (self.e1(Oc::Abs, x), self.e1(Oc::Abs, y));
                        self.e2(Oc::Add, x, y)
                    })
                    .collect();
                Val::new(&r)
            }
            Modf => {
                let _ = ty;
                Val::none()
            }
        }
    }

    // ---- the finished program

    /// What was laid out, cut to what the outputs need, in as few registers as hold it.
    fn finish(mut self, outs: &[Atom], n_inputs: u32) -> Prog {
        let nv = self.def.len();
        // what is needed, working back from the outputs
        let mut used = vec![false; nv];
        for o in outs {
            if let R(r) = o {
                used[*r as usize] = true;
            }
        }
        let n = self.ops.len();
        let mut keep = vec![false; n];
        // a skip is kept when something it steps over is: found walking back
        let mut live_after: Vec<u32> = vec![0; n + 1];
        let mut count = 0u32;
        for i in (0..n).rev() {
            let op = self.ops[i];
            match op.oc {
                Oc::Nop => {}
                Oc::Skip => {
                    // kept operations between here and its target
                    if count - live_after[(op.d as usize).min(n)] > 0 {
                        keep[i] = true;
                        used[op.a as usize] = true;
                    }
                }
                _ => {
                    if used[op.d as usize] {
                        keep[i] = true;
                        count += 1;
                        let k = arity(op.oc);
                        if k >= 1 {
                            used[op.a as usize] = true;
                        }
                        if k >= 2 {
                            used[op.b as usize] = true;
                        }
                        if k >= 3 {
                            used[op.c as usize] = true;
                        }
                    }
                }
            }
            live_after[i] = count;
        }
        // (live_after[i] counts kept operations from i to the end, i included)
        let mut remap = vec![0u32; n + 1];
        let mut ops: Vec<Op> = Vec::with_capacity(count as usize + 8);
        for i in 0..n {
            remap[i] = ops.len() as u32;
            if keep[i] {
                ops.push(self.ops[i]);
            }
        }
        remap[n] = ops.len() as u32;
        for op in ops.iter_mut() {
            if op.oc == Oc::Skip {
                op.d = remap[(op.d as usize).min(n)];
            }
        }
        // registers: inputs and constants keep one each; the rest share, each free again
        // after its last use
        let mut last = vec![0u32; nv];
        for (i, op) in ops.iter().enumerate() {
            let k = if op.oc == Oc::Skip { 1 } else { arity(op.oc) };
            let i = i as u32 + 1;
            if k >= 1 {
                last[op.a as usize] = i;
            }
            if k >= 2 {
                last[op.b as usize] = i;
            }
            if k >= 3 {
                last[op.c as usize] = i;
            }
        }
        for o in outs {
            if let R(r) = o {
                last[*r as usize] = u32::MAX;
            }
        }
        let mut phys = vec![u32::MAX; nv];
        let mut next = 0u32;
        let mut inputs = Vec::new();
        for r in 0..(n_inputs as usize).min(nv) {
            if used[r] {
                phys[r] = next;
                inputs.push((r as u32, next));
                next += 1;
            }
        }
        let mut consts = Vec::new();
        for (r, bits) in self.consts.drain(..) {
            if used[r as usize] {
                phys[r as usize] = next;
                consts.push((next, bits));
                next += 1;
            }
        }
        let mut free: Vec<u32> = Vec::new();
        for i in 0..ops.len() {
            let op = ops[i];
            let k = if op.oc == Oc::Skip { 1 } else { arity(op.oc) };
            let srcs = [op.a, op.b, op.c];
            if op.oc != Oc::Skip {
                let d = match free.pop() {
                    Some(d) => d,
                    None => {
                        next += 1;
                        next - 1
                    }
                };
                phys[op.d as usize] = d;
                ops[i].d = d;
                if last[op.d as usize] == 0 {
                    // made and never read (cannot be: it was kept because it is used)
                    free.push(d);
                }
            }
            let mut done = [u32::MAX; 3];
            for (j, s) in srcs.iter().enumerate().take(k) {
                let p = phys[*s as usize];
                match j {
                    0 => ops[i].a = p,
                    1 => ops[i].b = p,
                    _ => ops[i].c = p,
                }
                // its last use, and it is not an input or a constant: free for the next
                if last[*s as usize] == i as u32 + 1 && self.def[*s as usize] != u32::MAX && !done.contains(s) {
                    done[j] = *s;
                    free.push(p);
                }
            }
        }
        let outs = outs
            .iter()
            .map(|o| match o {
                K(b) => Out::K(*b),
                R(r) => Out::R(phys[*r as usize]),
            })
            .collect();
        Prog { ops, nreg: next as usize, consts, inputs, outs, notes: self.notes }
    }
}

impl Prog {
    /// Registers for a run of this program, the constants in theirs.
    pub fn registers(&self) -> Vec<Row> {
        let mut regs = vec![[0u32; L]; self.nreg.max(1)];
        for (r, bits) in self.consts.iter() {
            regs[*r as usize] = [*bits; L];
        }
        regs
    }
}
