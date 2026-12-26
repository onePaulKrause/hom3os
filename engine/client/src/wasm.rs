//! WebAssembly for game modules: a module is decoded
//! and checked in full (every function's types, every branch, every index), compiled to the
//! engine's own instruction list and run by an interpreter in safe Rust. A module reaches
//! nothing but its own memory, tables and globals; the outside world is what its host gives
//! it (gamerun.rs), function by function. Taken: the 1.0 core, sign extension, saturating
//! conversions, bulk memory, multiple values, reference types (tables of functions), extended
//! constant expressions. Refused at load: SIMD, threads, exceptions, tail calls, more than one
//! memory, imported memories, tables or globals.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const PAGE: usize = 65536;
/// The most memory a module may have: 1 GiB (16384 pages), whatever it asks for.
pub const MAX_PAGES: u32 = 16384;
const MAX_LOCALS: usize = 50_000;
const MAX_FUNCS: usize = 1_000_000;
/// Types and imports a module may name (a compiler's output has a few hundred at most).
const MAX_TYPES: usize = 10_000;
const MAX_IMPORTS: usize = 1_000;
const MAX_TABLE: u32 = 10_000_000;
/// Slots of the value stack (8 bytes each) and calls deep.
const STACK: usize = 1 << 20;
const DEPTH: usize = 20_000;
/// Loop turns and calls between two looks at the stop flag.
const FUEL: u32 = 1 << 20;
/// On a jump's target: the jump goes back to a loop's start (it counts a turn).
const BACK: u32 = 1 << 31;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ty {
    I32,
    I64,
    F32,
    F64,
    Func,
    Extern,
    /// (checking only) any type: what an unreachable stretch gives
    Any,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FuncType {
    pub params: Vec<Ty>,
    pub results: Vec<Ty>,
}

/// A run that stopped: why, in words.
#[derive(Debug, Clone, PartialEq)]
pub struct Trap(pub String);

fn trap<T>(s: &str) -> Result<T, Trap> {
    Err(Trap(s.to_string()))
}

pub struct Import {
    pub module: String,
    pub name: String,
    pub ty: u32,
}

#[derive(Clone)]
pub struct Global {
    pub ty: Ty,
    pub mutable: bool,
    pub init: u64,
}

enum ElemMode {
    Active(u32, u32),
    Passive,
    Declared,
}

struct Elem {
    mode: ElemMode,
    funcs: Vec<Option<u32>>,
}

struct Data {
    active: Option<u32>,
    bytes: Vec<u8>,
}

pub struct Func {
    pub ty: u32,
    pub pc: u32,
    pub params: u32,
    pub results: u32,
    /// params and declared locals
    pub locals: u32,
    /// the most values on its operand stack at once
    pub max: u32,
}

#[derive(Clone, Copy)]
struct Br {
    pc: u32,
    /// the kept values go from slots src.. to dst.. of the frame
    src: u32,
    dst: u32,
    keep: u32,
}

// ------------------------------------------------------------------------- reading the bytes

struct R<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> R<'a> {
    fn new(b: &'a [u8]) -> R<'a> {
        R { b, p: 0 }
    }
    fn end(&self) -> bool {
        self.p >= self.b.len()
    }
    fn byte(&mut self) -> Result<u8, String> {
        let v = *self.b.get(self.p).ok_or("the module ends early")?;
        self.p += 1;
        Ok(v)
    }
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.p.checked_add(n).ok_or("a length past the end")?;
        let s = self.b.get(self.p..end).ok_or("a length past the end")?;
        self.p = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, String> {
        let mut v: u64 = 0;
        for i in 0..5 {
            let c = self.byte()?;
            v |= ((c & 0x7f) as u64) << (7 * i);
            if c & 0x80 == 0 {
                if i == 4 && c > 0x0f {
                    return Err("a number too big for 32 bits".to_string());
                }
                return Ok(v as u32);
            }
        }
        Err("a number too long".to_string())
    }
    fn signed(&mut self, bits: u32) -> Result<i64, String> {
        let mut v: i64 = 0;
        let mut shift = 0u32;
        let most = (bits + 6) / 7;
        for i in 0..most {
            let c = self.byte()?;
            v |= ((c & 0x7f) as i64) << shift;
            shift += 7;
            if c & 0x80 == 0 {
                if i == most - 1 {
                    // the last byte's unused bits must repeat the sign
                    let used = bits - 7 * (most - 1);
                    let rest = (c as i8) << 1 >> 1;
                    let top = rest >> (used - 1);
                    if top != 0 && top != -1 {
                        return Err("a signed number too big".to_string());
                    }
                }
                if shift < 64 && c & 0x40 != 0 {
                    v |= -1i64 << shift;
                }
                return Ok(v);
            }
        }
        Err("a signed number too long".to_string())
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(self.signed(32)? as i32)
    }
    fn i64(&mut self) -> Result<i64, String> {
        self.signed(64)
    }
    fn f32(&mut self) -> Result<u32, String> {
        let s = self.bytes(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn f64(&mut self) -> Result<u64, String> {
        let s = self.bytes(8)?;
        Ok(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
    }
    fn name(&mut self) -> Result<String, String> {
        let n = self.u32()? as usize;
        let s = self.bytes(n)?;
        String::from_utf8(s.to_vec()).map_err(|_| "a name that is not UTF-8".to_string())
    }
    fn valtype(&mut self) -> Result<Ty, String> {
        match self.byte()? {
            0x7f => Ok(Ty::I32),
            0x7e => Ok(Ty::I64),
            0x7d => Ok(Ty::F32),
            0x7c => Ok(Ty::F64),
            0x70 => Ok(Ty::Func),
            0x6f => Ok(Ty::Extern),
            0x7b => Err("SIMD values (not taken)".to_string()),
            t => Err(format!("an unknown value type 0x{:02x}", t)),
        }
    }
    fn limits(&mut self) -> Result<(u32, Option<u32>), String> {
        match self.byte()? {
            0x00 => Ok((self.u32()?, None)),
            0x01 => {
                let a = self.u32()?;
                let b = self.u32()?;
                if b < a {
                    return Err("limits whose maximum is below their minimum".to_string());
                }
                Ok((a, Some(b)))
            }
            0x02 | 0x03 => Err("shared memory (threads: not taken)".to_string()),
            _ => Err("64-bit or unknown limits (not taken)".to_string()),
        }
    }
}

// ------------------------------------------------------------------------- the module

pub struct Module {
    pub types: Vec<FuncType>,
    pub imports: Vec<Import>,
    /// every function's type index: imports first
    pub func_types: Vec<u32>,
    /// the defined functions (index minus the imports)
    pub funcs: Vec<Func>,
    tables: Vec<(u32, Option<u32>)>,
    pub memory: Option<(u32, Option<u32>)>,
    pub globals: Vec<Global>,
    pub exports: HashMap<String, (u8, u32)>,
    start: Option<u32>,
    elems: Vec<Elem>,
    datas: Vec<Data>,
    code: Vec<Ins>,
    consts: Vec<u64>,
    /// indirect calls: (canonical type, table)
    inds: Vec<(u32, u32)>,
    brs: Vec<Br>,
    canon: Vec<u32>,
    /// functions whose address is taken (may be in a table or made by ref.func)
    refs: Vec<bool>,
    data_count: u32,
}

fn const_expr(r: &mut R, globals: &[Global], nfuncs: usize, want: Ty) -> Result<u64, String> {
    let mut st: Vec<(Ty, u64)> = Vec::new();
    loop {
        let op = r.byte()?;
        match op {
            0x0b => break,
            0x41 => st.push((Ty::I32, r.i32()? as u32 as u64)),
            0x42 => st.push((Ty::I64, r.i64()? as u64)),
            0x43 => st.push((Ty::F32, r.f32()? as u64)),
            0x44 => st.push((Ty::F64, r.f64()?)),
            0x23 => {
                let g = r.u32()? as usize;
                let gl = globals.get(g).ok_or("a constant reads a global that is not there")?;
                if gl.mutable {
                    return Err("a constant reads a global that can change".to_string());
                }
                st.push((gl.ty, gl.init));
            }
            0xd0 => {
                let t = r.byte()?;
                st.push((if t == 0x6f { Ty::Extern } else { Ty::Func }, u64::MAX));
            }
            0xd2 => {
                let f = r.u32()?;
                if f as usize >= nfuncs {
                    return Err("a constant names a function that is not there".to_string());
                }
                st.push((Ty::Func, f as u64));
            }
            0x6a | 0x6b | 0x6c | 0x7c | 0x7d | 0x7e => {
                let (tb, b) = st.pop().ok_or("a constant expression short of values")?;
                let (ta, a) = st.pop().ok_or("a constant expression short of values")?;
                let t = if op < 0x70 { Ty::I32 } else { Ty::I64 };
                if ta != t || tb != t {
                    return Err("a constant expression of the wrong type".to_string());
                }
                let v = match op {
                    0x6a => (a as u32).wrapping_add(b as u32) as u64,
                    0x6b => (a as u32).wrapping_sub(b as u32) as u64,
                    0x6c => (a as u32).wrapping_mul(b as u32) as u64,
                    0x7c => a.wrapping_add(b),
                    0x7d => a.wrapping_sub(b),
                    _ => a.wrapping_mul(b),
                };
                st.push((t, v));
            }
            _ => return Err(format!("an instruction 0x{:02x} a constant may not have", op)),
        }
    }
    match st.as_slice() {
        [(t, v)] if *t == want || (want == Ty::Func && *t == Ty::Func) => Ok(*v),
        _ => Err("a constant expression of the wrong type".to_string()),
    }
}

impl Module {
    pub fn parse(bytes: &[u8]) -> Result<Module, String> {
        let mut r = R::new(bytes);
        if r.bytes(8).map_err(|_| "not a WebAssembly module".to_string())? != b"\0asm\x01\0\0\0" {
            return Err("not a WebAssembly module (version 1)".to_string());
        }
        let mut m = Module {
            types: Vec::new(),
            imports: Vec::new(),
            func_types: Vec::new(),
            funcs: Vec::new(),
            tables: Vec::new(),
            memory: None,
            globals: Vec::new(),
            exports: HashMap::new(),
            start: None,
            elems: Vec::new(),
            datas: Vec::new(),
            code: Vec::new(),
            consts: Vec::new(),
            inds: Vec::new(),
            brs: Vec::new(),
            canon: Vec::new(),
            refs: Vec::new(),
            data_count: 0,
        };
        let mut declared: Vec<u32> = Vec::new();
        let mut data_count: Option<u32> = None;
        let mut bodies: Vec<&[u8]> = Vec::new();
        let mut last = 0u8;
        while !r.end() {
            let id = r.byte()?;
            let len = r.u32()? as usize;
            let body = r.bytes(len)?;
            if id != 0 {
                // sections in their order, each once (datacount sits between element and code)
                let rank = |i: u8| match i {
                    12 => 95,
                    10 => 100,
                    11 => 110,
                    n => n * 10,
                };
                if rank(id) <= rank(last) {
                    return Err(format!("section {} out of order", id));
                }
                last = id;
            }
            let mut s = R::new(body);
            match id {
                0 => continue,
                1 => {
                    for _ in 0..s.u32()? {
                        if s.byte()? != 0x60 {
                            return Err("a type that is not a function".to_string());
                        }
                        let mut params = Vec::new();
                        for _ in 0..s.u32()? {
                            params.push(s.valtype()?);
                        }
                        let mut results = Vec::new();
                        for _ in 0..s.u32()? {
                            results.push(s.valtype()?);
                        }
                        if m.types.len() >= MAX_TYPES {
                            return Err("too many types".to_string());
                        }
                        m.types.push(FuncType { params, results });
                    }
                }
                2 => {
                    for _ in 0..s.u32()? {
                        let module = s.name()?;
                        let name = s.name()?;
                        match s.byte()? {
                            0x00 => {
                                let ty = s.u32()?;
                                if ty as usize >= m.types.len() {
                                    return Err(format!("{}.{} has a type that is not there", module, name));
                                }
                                if m.imports.len() >= MAX_IMPORTS {
                                    return Err("too many imports".to_string());
                                }
                                m.func_types.push(ty);
                                m.imports.push(Import { module, name, ty });
                            }
                            k => {
                                let what = ["a function", "a table", "a memory", "a global", "a tag"].get(k as usize).copied().unwrap_or("something");
                                return Err(format!("{}.{}: it imports {} (only functions are given)", module, name, what));
                            }
                        }
                    }
                }
                3 => {
                    for _ in 0..s.u32()? {
                        let ty = s.u32()?;
                        if ty as usize >= m.types.len() {
                            return Err("a function of a type that is not there".to_string());
                        }
                        declared.push(ty);
                        m.func_types.push(ty);
                    }
                    if m.func_types.len() > MAX_FUNCS {
                        return Err("too many functions".to_string());
                    }
                }
                4 => {
                    for _ in 0..s.u32()? {
                        let t = s.valtype()?;
                        if t != Ty::Func && t != Ty::Extern {
                            return Err("a table of something other than references".to_string());
                        }
                        let (a, b) = s.limits()?;
                        if a > MAX_TABLE {
                            return Err("a table too big".to_string());
                        }
                        m.tables.push((a, b));
                    }
                }
                5 => {
                    let n = s.u32()?;
                    if n > 1 {
                        return Err("more than one memory (not taken)".to_string());
                    }
                    if n == 1 {
                        let (a, b) = s.limits()?;
                        if a > MAX_PAGES {
                            return Err(format!("a memory of {} pages (at most {})", a, MAX_PAGES));
                        }
                        if b.map(|b| b > 65536).unwrap_or(false) {
                            return Err("a memory larger than 4 GiB".to_string());
                        }
                        m.memory = Some((a, b));
                    }
                }
                6 => {
                    for _ in 0..s.u32()? {
                        let ty = s.valtype()?;
                        let mutable = match s.byte()? {
                            0 => false,
                            1 => true,
                            _ => return Err("a global neither fixed nor changing".to_string()),
                        };
                        let init = const_expr(&mut s, &m.globals, m.func_types.len(), ty)?;
                        m.globals.push(Global { ty, mutable, init });
                    }
                }
                7 => {
                    for _ in 0..s.u32()? {
                        let name = s.name()?;
                        let kind = s.byte()?;
                        let idx = s.u32()?;
                        let ok = match kind {
                            0 => (idx as usize) < m.func_types.len(),
                            1 => (idx as usize) < m.tables.len(),
                            2 => idx == 0 && m.memory.is_some(),
                            3 => (idx as usize) < m.globals.len(),
                            _ => false,
                        };
                        if !ok {
                            return Err(format!("the export {} names something that is not there", name));
                        }
                        if m.exports.insert(name.clone(), (kind, idx)).is_some() {
                            return Err(format!("{} exported twice", name));
                        }
                    }
                }
                8 => {
                    let f = s.u32()?;
                    let ty = m.func_types.get(f as usize).ok_or("a start function that is not there")?;
                    let t = &m.types[*ty as usize];
                    if !t.params.is_empty() || !t.results.is_empty() {
                        return Err("a start function that takes or gives values".to_string());
                    }
                    m.start = Some(f);
                }
                9 => {
                    for _ in 0..s.u32()? {
                        let flags = s.u32()?;
                        if flags > 7 {
                            return Err("an element segment of an unknown kind".to_string());
                        }
                        let mut table = 0;
                        let mut offset = None;
                        if flags & 1 == 0 {
                            if flags & 2 != 0 {
                                table = s.u32()?;
                            }
                            offset = Some(const_expr(&mut s, &m.globals, m.func_types.len(), Ty::I32)? as u32);
                        }
                        if flags & 3 != 0 {
                            // an element kind (0: functions) or a reference type
                            let k = s.byte()?;
                            if flags & 4 == 0 && k != 0 {
                                return Err("an element segment of an unknown kind".to_string());
                            }
                            if flags & 4 != 0 && k != 0x70 {
                                return Err("an element segment of other than functions".to_string());
                            }
                        }
                        let mut funcs = Vec::new();
                        for _ in 0..s.u32()? {
                            if flags & 4 == 0 {
                                let f = s.u32()?;
                                if f as usize >= m.func_types.len() {
                                    return Err("an element names a function that is not there".to_string());
                                }
                                funcs.push(Some(f));
                            } else {
                                let v = const_expr(&mut s, &m.globals, m.func_types.len(), Ty::Func)?;
                                funcs.push(if v == u64::MAX { None } else { Some(v as u32) });
                            }
                        }
                        let mode = match offset {
                            Some(o) => {
                                if table as usize >= m.tables.len() {
                                    return Err("an element segment for a table that is not there".to_string());
                                }
                                ElemMode::Active(table, o)
                            }
                            None if flags & 2 != 0 => ElemMode::Declared,
                            None => ElemMode::Passive,
                        };
                        m.elems.push(Elem { mode, funcs });
                    }
                }
                12 => {
                    let n = s.u32()?;
                    data_count = Some(n);
                    m.data_count = n;
                }
                10 => {
                    let n = s.u32()? as usize;
                    if n != declared.len() {
                        return Err("as many bodies as functions, it was not".to_string());
                    }
                    for _ in 0..n {
                        let len = s.u32()? as usize;
                        bodies.push(s.bytes(len)?);
                    }
                }
                11 => {
                    let n = s.u32()?;
                    if let Some(c) = data_count {
                        if c != n {
                            return Err("a data count that differs from the data".to_string());
                        }
                    }
                    for _ in 0..n {
                        let flags = s.u32()?;
                        let active = match flags {
                            0 => Some(const_expr(&mut s, &m.globals, m.func_types.len(), Ty::I32)? as u32),
                            1 => None,
                            2 => {
                                if s.u32()? != 0 {
                                    return Err("data for a memory that is not there".to_string());
                                }
                                Some(const_expr(&mut s, &m.globals, m.func_types.len(), Ty::I32)? as u32)
                            }
                            _ => return Err("a data segment of an unknown kind".to_string()),
                        };
                        if active.is_some() && m.memory.is_none() {
                            return Err("data for a memory that is not there".to_string());
                        }
                        let len = s.u32()? as usize;
                        m.datas.push(Data { active, bytes: s.bytes(len)?.to_vec() });
                    }
                }
                _ => return Err(format!("an unknown section {}", id)),
            }
            if id != 0 && !s.end() {
                return Err(format!("section {} longer than its contents", id));
            }
        }
        if bodies.len() != declared.len() {
            return Err("functions without bodies".to_string());
        }
        if data_count.map(|c| c as usize != m.datas.len()).unwrap_or(false) {
            return Err("a data count that differs from the data".to_string());
        }
        // types that are the same are one type, for indirect calls
        for i in 0..m.types.len() {
            let c = (0..i).find(|j| m.types[*j] == m.types[i]).unwrap_or(i);
            m.canon.push(c as u32);
        }
        m.refs = vec![false; m.func_types.len()];
        for e in &m.elems {
            for f in e.funcs.iter().flatten() {
                m.refs[*f as usize] = true;
            }
        }
        for g in &m.globals {
            if g.ty == Ty::Func && g.init != u64::MAX {
                m.refs[g.init as usize] = true;
            }
        }
        for (_, (k, i)) in m.exports.iter() {
            if *k == 0 {
                m.refs[*i as usize] = true;
            }
        }
        let has_count = data_count.is_some();
        for (i, body) in bodies.iter().enumerate() {
            let ty = declared[i];
            compile(&mut m, ty, body, has_count).map_err(|e| format!("function {}: {}", m.imports.len() + i, e))?;
        }
        Ok(m)
    }

    pub fn export_func(&self, name: &str) -> Option<u32> {
        match self.exports.get(name) {
            Some((0, f)) => Some(*f),
            _ => None,
        }
    }

    pub fn func_type(&self, f: u32) -> Option<&FuncType> {
        self.func_types.get(f as usize).map(|t| &self.types[*t as usize])
    }

    /// Instructions in the engine's own list (all functions).
    pub fn code_len(&self) -> usize {
        self.code.len()
    }

    /// The compiled code of every function, one instruction to a line (for reading).
    pub fn dump(&self) -> String {
        let mut out = String::new();
        let ni = self.imports.len();
        for (i, f) in self.funcs.iter().enumerate() {
            let end = self.funcs.get(i + 1).map(|g| g.pc as usize).unwrap_or(self.code.len());
            let name = self.exports.iter().find(|(_, (k, x))| *k == 0 && *x as usize == i + ni).map(|(n, _)| n.as_str()).unwrap_or("");
            out.push_str(&format!("func {} {} (locals {}, stack {})\n", i + ni, name, f.locals, f.max));
            for pc in f.pc as usize..end {
                let c = self.code[pc];
                out.push_str(&format!("  {:5} {:?} d{} a{} c{} b{}\n", pc, c.k, c.d, c.a, c.c, c.b));
            }
        }
        out
    }
}

// ------------------------------------------------------------------------- the engine's instructions

/// One instruction: its kind and three numbers, most often slots of the running function's
/// frame (`d` where the result goes, `a` and `b` what it reads). A frame is the function's
/// locals, then its operand stack, each value in a 64-bit slot (an i32 or f32 in the low half).
/// Compiling names every operand by its slot, so most `local.get`s cost nothing, constants
/// sit in the instruction, and a comparison and the branch on it are one instruction.
///
/// Slots are 16-bit numbers and a running function sees its frame as an array of 65536 slots,
/// so no slot can be out of range and the compiler leaves those checks out. `b` holds what may
/// need 32 bits: a constant, a memory offset, a jump's target, an index; or a third slot. `c`
/// is a spare small number (joined instructions).
#[derive(Clone, Copy)]
pub struct Ins {
    k: K,
    d: u16,
    a: u16,
    c: u16,
    b: u32,
}

/// Slots a function's frame may have (locals and its operand stack).
const FRAME: usize = 65536;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum K {
    Unreachable,
    // jumps: to b; on slot d; on d against a
    Jump,
    JumpIf,
    JumpUnless,
    JEq,
    JNe,
    JLtS,
    JLtU,
    JGtS,
    JGtU,
    JLeS,
    JLeU,
    JGeS,
    JGeU,
    // the same against a constant (its halves in a and c)
    JEqI,
    JNeI,
    JLtSI,
    JLtUI,
    JGtSI,
    JGtUI,
    JLeSI,
    JLeUI,
    JGeSI,
    JGeUI,
    // d = a + c (signed); on d, to b: a counted loop's end
    AddJump,
    // branches that move kept values: brs[b] (on slot d)
    Br,
    BrIf,
    BrTable,
    Return,
    Call,
    CallHost,
    CallIndirect,
    Copy,
    Const32,
    Const64,
    Select,
    GlobalGet,
    GlobalSet,
    TableGet,
    TableSet,
    TableSize,
    TableGrow,
    TableFill,
    TableCopy,
    TableInit,
    ElemDrop,
    RefIsNull,
    // loads: d = memory[a + b]
    I32Load,
    I64Load,
    I32Load8S,
    I32Load8U,
    I32Load16S,
    I32Load16U,
    I64Load8S,
    I64Load8U,
    I64Load16S,
    I64Load16U,
    I64Load32S,
    // loads from a sum of two slots: d = memory[(a + (b << c)) mod 2^32]
    I32LoadX,
    I32Load8UX,
    I32Load8SX,
    I32Load16UX,
    I32Load16SX,
    I64LoadX,
    // loads from a table at a fixed place: d = memory[((a << c) + b) mod 2^32], b a constant
    I32LoadI,
    I32Load8UI,
    I32Load8SI,
    I32Load16UI,
    I32Load16SI,
    I64LoadI,
    // a byte that says which byte: d = memory[c + memory[a + b]] (each sum mod 2^32)
    I32Load8UXX,
    // stores: memory[a + b] = d
    I32Store,
    I64Store,
    I32Store8,
    I32Store16,
    I64Store32,
    MemorySize,
    MemoryGrow,
    MemoryCopy,
    MemoryFill,
    MemoryInit,
    DataDrop,
    I32Eqz,
    I32Eq,
    I32Ne,
    I32LtS,
    I32LtU,
    I32GtS,
    I32GtU,
    I32LeS,
    I32LeU,
    I32GeS,
    I32GeU,
    I64Eqz,
    I64Eq,
    I64Ne,
    I64LtS,
    I64LtU,
    I64GtS,
    I64GtU,
    I64LeS,
    I64LeU,
    I64GeS,
    I64GeU,
    F32Eq,
    F32Ne,
    F32Lt,
    F32Gt,
    F32Le,
    F32Ge,
    F64Eq,
    F64Ne,
    F64Lt,
    F64Gt,
    F64Le,
    F64Ge,
    I32Clz,
    I32Ctz,
    I32Popcnt,
    I32Add,
    I32Sub,
    I32Mul,
    I32DivS,
    I32DivU,
    I32RemS,
    I32RemU,
    I32And,
    I32Or,
    I32Xor,
    I32Shl,
    I32ShrS,
    I32ShrU,
    I32Rotl,
    I32Rotr,
    I64Clz,
    I64Ctz,
    I64Popcnt,
    I64Add,
    I64Sub,
    I64Mul,
    I64DivS,
    I64DivU,
    I64RemS,
    I64RemU,
    I64And,
    I64Or,
    I64Xor,
    I64Shl,
    I64ShrS,
    I64ShrU,
    I64Rotl,
    I64Rotr,
    F32Abs,
    F32Neg,
    F32Ceil,
    F32Floor,
    F32Trunc,
    F32Nearest,
    F32Sqrt,
    F32Add,
    F32Sub,
    F32Mul,
    F32Div,
    F32Min,
    F32Max,
    F32Copysign,
    F64Abs,
    F64Neg,
    F64Ceil,
    F64Floor,
    F64Trunc,
    F64Nearest,
    F64Sqrt,
    F64Add,
    F64Sub,
    F64Mul,
    F64Div,
    F64Min,
    F64Max,
    F64Copysign,
    I32WrapI64,
    I32TruncF32S,
    I32TruncF32U,
    I32TruncF64S,
    I32TruncF64U,
    I64ExtendI32S,
    I64TruncF32S,
    I64TruncF32U,
    I64TruncF64S,
    I64TruncF64U,
    F32ConvertI32S,
    F32ConvertI32U,
    F32ConvertI64S,
    F32ConvertI64U,
    F32DemoteF64,
    F64ConvertI32S,
    F64ConvertI32U,
    F64ConvertI64S,
    F64ConvertI64U,
    F64PromoteF32,
    I32Extend8S,
    I32Extend16S,
    I64Extend8S,
    I64Extend16S,
    I64Extend32S,
    I32TruncSatF32S,
    I32TruncSatF32U,
    I32TruncSatF64S,
    I32TruncSatF64U,
    I64TruncSatF32S,
    I64TruncSatF32U,
    I64TruncSatF64S,
    I64TruncSatF64U,
    // with a constant (b) for the second operand
    I32AddI,
    I32SubI,
    I32MulI,
    I32AndI,
    I32OrI,
    I32XorI,
    I32ShlI,
    I32ShrSI,
    I32ShrUI,
    I32EqI,
    I32NeI,
    I32LtSI,
    I32LtUI,
    I32GtSI,
    I32GtUI,
    I32LeSI,
    I32LeUI,
    I32GeSI,
    I32GeUI,
    I64AddI,
    I64AndI,
    I64ShlI,
    I64ShrSI,
    I64ShrUI,
    F32AddI,
    F32SubI,
    F32MulI,
    F32DivI,
    // d = (a >> c) & b, b a constant
    I32Bits,
    // d = a + (b << c), c a constant
    I32AddShl,
    // d = c + a * b, the product rounded and then the sum, as the two instructions do
    F32MulAdd,
}

/// The comparison a jump is made of, and the jump that does the opposite.
fn jump_of(k: K) -> Option<(K, K)> {
    Some(match k {
        K::I32Eq => (K::JEq, K::JNe),
        K::I32Ne => (K::JNe, K::JEq),
        K::I32LtS => (K::JLtS, K::JGeS),
        K::I32LtU => (K::JLtU, K::JGeU),
        K::I32GtS => (K::JGtS, K::JLeS),
        K::I32GtU => (K::JGtU, K::JLeU),
        K::I32LeS => (K::JLeS, K::JGtS),
        K::I32LeU => (K::JLeU, K::JGtU),
        K::I32GeS => (K::JGeS, K::JLtS),
        K::I32GeU => (K::JGeU, K::JLtU),
        K::I32EqI => (K::JEqI, K::JNeI),
        K::I32NeI => (K::JNeI, K::JEqI),
        K::I32LtSI => (K::JLtSI, K::JGeSI),
        K::I32LtUI => (K::JLtUI, K::JGeUI),
        K::I32GtSI => (K::JGtSI, K::JLeSI),
        K::I32GtUI => (K::JGtUI, K::JLeUI),
        K::I32LeSI => (K::JLeSI, K::JGtSI),
        K::I32LeUI => (K::JLeUI, K::JGtUI),
        K::I32GeSI => (K::JGeSI, K::JLtSI),
        K::I32GeUI => (K::JGeUI, K::JLtUI),
        _ => return None,
    })
}

/// The comparisons whose second operand is a constant.
fn against_constant(k: K) -> bool {
    matches!(k, K::I32EqI | K::I32NeI | K::I32LtSI | K::I32LtUI | K::I32GtSI | K::I32GtUI | K::I32LeSI | K::I32LeUI | K::I32GeSI | K::I32GeUI)
}

/// The same operation with its second operand a constant: (kind, whether it is 64-bit, and
/// whether the operands may swap).
fn imm_of(k: K) -> Option<(K, bool, bool)> {
    Some(match k {
        K::I32Add => (K::I32AddI, false, true),
        K::I32Sub => (K::I32SubI, false, false),
        K::I32Mul => (K::I32MulI, false, true),
        K::I32And => (K::I32AndI, false, true),
        K::I32Or => (K::I32OrI, false, true),
        K::I32Xor => (K::I32XorI, false, true),
        K::I32Shl => (K::I32ShlI, false, false),
        K::I32ShrS => (K::I32ShrSI, false, false),
        K::I32ShrU => (K::I32ShrUI, false, false),
        K::I32Eq => (K::I32EqI, false, true),
        K::I32Ne => (K::I32NeI, false, true),
        K::I32LtS => (K::I32LtSI, false, false),
        K::I32LtU => (K::I32LtUI, false, false),
        K::I32GtS => (K::I32GtSI, false, false),
        K::I32GtU => (K::I32GtUI, false, false),
        K::I32LeS => (K::I32LeSI, false, false),
        K::I32LeU => (K::I32LeUI, false, false),
        K::I32GeS => (K::I32GeSI, false, false),
        K::I32GeU => (K::I32GeUI, false, false),
        K::I64Add => (K::I64AddI, true, true),
        K::I64And => (K::I64AndI, true, true),
        K::I64Shl => (K::I64ShlI, true, false),
        K::I64ShrS => (K::I64ShrSI, true, false),
        K::I64ShrU => (K::I64ShrUI, true, false),
        K::F32Add => (K::F32AddI, false, true),
        K::F32Sub => (K::F32SubI, false, false),
        K::F32Mul => (K::F32MulI, false, true),
        K::F32Div => (K::F32DivI, false, false),
        _ => return None,
    })
}

// ------------------------------------------------------------------------- checking and compiling

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Block,
    Loop,
    If,
    Else,
    Func,
}

enum Fix {
    Code(usize),
    Br(usize),
}

struct Ctl {
    kind: Kind,
    params: Vec<Ty>,
    results: Vec<Ty>,
    height: usize,
    unreachable: bool,
    /// where a branch to a loop goes
    start: usize,
    fixes: Vec<Fix>,
    /// an if's jump to its else (or end)
    jump: Option<usize>,
}

/// Where a value on the operand stack is while compiling: in its own slot, still in a local
/// (a `local.get` not yet copied), or a constant not yet written anywhere.
#[derive(Clone, Copy, PartialEq)]
enum Loc {
    Slot,
    Local(u32),
    Const(u64),
}

#[derive(Clone, Copy)]
struct E {
    t: Ty,
    loc: Loc,
}

struct C<'m> {
    m: &'m mut Module,
    ops: Vec<E>,
    ctl: Vec<Ctl>,
    locals: Vec<Ty>,
    nl: usize,
    max: usize,
    has_count: bool,
    /// a branch may land here: what is emitted from here on is never joined with what is before
    landing: usize,
    /// the last instruction emitted, when it put a value in its slot `d` (it may be told to
    /// put it in a local instead)
    last_val: Option<usize>,
    /// values at the bottom of `ops` known to be in their slots
    clean: usize,
}

fn is_num(t: Ty) -> bool {
    matches!(t, Ty::I32 | Ty::I64 | Ty::F32 | Ty::F64)
}

impl<'m> C<'m> {
    fn live(&self) -> bool {
        !self.ctl.last().map(|c| c.unreachable).unwrap_or(true)
    }
    /// (a slot past 65535 is refused when the function is done: `compile`)
    fn nat(&self, pos: usize) -> u32 {
        (self.nl + pos) as u32
    }
    fn emit(&mut self, k: K, d: u32, a: u32, b: u32) {
        self.emit_c(k, d, a, 0, b);
    }
    fn emit_c(&mut self, k: K, d: u32, a: u32, c: u32, b: u32) {
        if self.live() {
            self.m.code.push(Ins { k, d: d as u16, a: a as u16, c: c as u16, b });
            self.last_val = None;
        }
    }
    fn emit_val(&mut self, k: K, d: u32, a: u32, b: u32) {
        if self.live() {
            self.m.code.push(Ins { k, d: d as u16, a: a as u16, c: 0, b });
            self.last_val = Some(self.m.code.len() - 1);
        }
    }
    fn mark(&mut self) {
        self.landing = self.m.code.len();
        self.last_val = None;
    }
    fn push_loc(&mut self, t: Ty, loc: Loc) {
        self.ops.push(E { t, loc });
        if self.ops.len() > self.max {
            self.max = self.ops.len();
        }
    }
    fn push(&mut self, t: Ty) {
        self.push_loc(t, Loc::Slot);
    }
    fn pop(&mut self) -> Result<(E, usize), String> {
        let c = self.ctl.last().ok_or("code after the function's end")?;
        if self.ops.len() == c.height {
            if c.unreachable {
                return Ok((E { t: Ty::Any, loc: Loc::Slot }, self.ops.len()));
            }
            return Err("a value is missing".to_string());
        }
        let e = self.ops.pop().unwrap_or(E { t: Ty::Any, loc: Loc::Slot });
        self.clean = self.clean.min(self.ops.len());
        Ok((e, self.ops.len()))
    }
    fn pop_t(&mut self, want: Ty) -> Result<(E, usize), String> {
        let (e, p) = self.pop()?;
        if e.t != want && e.t != Ty::Any && want != Ty::Any {
            return Err(format!("a value of type {:?} where {:?} goes", e.t, want));
        }
        Ok((E { t: if e.t == Ty::Any { want } else { e.t }, loc: e.loc }, p))
    }
    fn pop_all(&mut self, ts: &[Ty]) -> Result<(), String> {
        for t in ts.iter().rev() {
            self.pop_t(*t)?;
        }
        Ok(())
    }
    /// Write a value into slot `dst` (nothing when it is there already).
    fn put(&mut self, e: E, pos: usize, dst: u32) {
        match e.loc {
            Loc::Slot => {
                let at = self.nat(pos);
                if at != dst {
                    self.emit_val(K::Copy, dst, at, 0);
                }
            }
            Loc::Local(l) => self.emit_val(K::Copy, dst, l, 0),
            Loc::Const(v) => {
                if v >> 32 == 0 {
                    self.emit_val(K::Const32, dst, 0, v as u32)
                } else {
                    self.m.consts.push(v);
                    let i = self.m.consts.len() as u32 - 1;
                    self.emit_val(K::Const64, dst, 0, i)
                }
            }
        }
    }
    /// The slot to read a popped value from (a constant is written into its own slot first).
    fn src(&mut self, e: E, pos: usize) -> u32 {
        match e.loc {
            Loc::Slot => self.nat(pos),
            Loc::Local(l) => l,
            Loc::Const(_) => {
                let at = self.nat(pos);
                self.put(e, pos, at);
                at
            }
        }
    }
    /// Values on the stack that are still a local or a constant, written into their slots.
    /// (`clean`: how many at the bottom are known to be in their slots already, so a module
    /// made to be slow to load is not.)
    fn mat(&mut self, from: usize) {
        self.clean = self.clean.min(self.ops.len());
        for i in from.max(self.clean)..self.ops.len() {
            let e = self.ops[i];
            if e.loc != Loc::Slot {
                let at = self.nat(i);
                self.put(e, i, at);
                self.ops[i].loc = Loc::Slot;
            }
        }
        if from <= self.clean {
            self.clean = self.ops.len();
        }
    }
    fn mat_local(&mut self, l: u32) {
        self.clean = self.clean.min(self.ops.len());
        for i in self.clean..self.ops.len() {
            let e = self.ops[i];
            if e.loc == Loc::Local(l) {
                let at = self.nat(i);
                self.put(e, i, at);
                self.ops[i].loc = Loc::Slot;
            }
        }
    }
    fn label(&self, depth: u32) -> Result<(Vec<Ty>, usize), String> {
        let n = self.ctl.len();
        if depth as usize >= n {
            return Err("a branch to a label that is not there".to_string());
        }
        let c = &self.ctl[n - 1 - depth as usize];
        Ok((if c.kind == Kind::Loop { c.params.clone() } else { c.results.clone() }, n - 1 - depth as usize))
    }
    fn unreachable(&mut self) {
        if let Some(c) = self.ctl.last_mut() {
            let h = c.height;
            c.unreachable = true;
            self.ops.truncate(h);
        }
        self.last_val = None;
    }
    /// The last instruction, if it put the value now at `pos` in its slot and may be changed.
    fn producer(&self, pos: usize) -> Option<usize> {
        let i = self.last_val?;
        if i + 1 != self.m.code.len() || i < self.landing || self.m.code[i].d as u32 != self.nat(pos) {
            return None;
        }
        // (these read their own destination first)
        if matches!(self.m.code[i].k, K::Select | K::TableGet | K::TableGrow) {
            return None;
        }
        Some(i)
    }
    /// The instruction before the last one, `i`, when no branch lands between them and slot `s`,
    /// which it may have filled, is one of the stack's own (read by `i` and by nothing else).
    fn before(&self, i: usize, s: u32) -> Option<usize> {
        let j = i.checked_sub(1)?;
        if j < self.landing || (s as usize) < self.nl || self.m.code[j].d as u32 != s {
            return None;
        }
        Some(j)
    }
    /// The last instruction becomes `ins`, which gives its value in its slot `d`.
    fn becomes(&mut self, i: usize, ins: Ins) {
        self.m.code[i] = ins;
        self.last_val = Some(i);
    }
    /// A jump to `target` (or to be fixed later) on condition `cond` (None: always); `when`:
    /// jump when the condition holds (br_if) or when it does not (if).
    fn jump(&mut self, cond: Option<(E, usize)>, when: bool) -> usize {
        let Some((e, pos)) = cond else {
            self.emit(K::Jump, 0, 0, 0);
            return self.m.code.len() - 1;
        };
        // a comparison just made into the condition's slot becomes the jump itself
        if e.loc == Loc::Slot {
            if let Some(i) = self.producer(pos) {
                let p = self.m.code[i];
                if let Some((yes, no)) = jump_of(p.k) {
                    // (a constant's upper half goes in c)
                    let c = if against_constant(p.k) { (p.b >> 16) as u16 } else { 0 };
                    self.m.code[i] = Ins { k: if when { yes } else { no }, d: p.a, a: p.b as u16, c, b: 0 };
                    self.last_val = None;
                    return i;
                }
                if p.k == K::I32Eqz {
                    self.m.code[i] = Ins { k: if when { K::JumpUnless } else { K::JumpIf }, d: p.a, a: 0, c: 0, b: 0 };
                    self.last_val = None;
                    return i;
                }
            }
        }
        let c = self.src(e, pos);
        // a count just changed by a constant, and round again while it is not 0
        if when && self.m.code.len() > self.landing {
            let i = self.m.code.len() - 1;
            let p = self.m.code[i];
            if p.k == K::I32AddI && p.d as u32 == c && p.b as i32 == p.b as i16 as i32 {
                self.m.code[i] = Ins { k: K::AddJump, d: p.d, a: p.a, c: p.b as u16, b: 0 };
                self.last_val = None;
                return i;
            }
        }
        self.emit(if when { K::JumpIf } else { K::JumpUnless }, c, 0, 0);
        self.m.code.len() - 1
    }
    /// A branch to label `depth`, its kept values on top of the stack; `cond` for br_if.
    fn branch(&mut self, depth: u32, cond: Option<(E, usize)>) -> Result<(), String> {
        let (types, idx) = self.label(depth)?;
        if !self.live() {
            return Ok(());
        }
        let k = types.len();
        let from = self.ops.len() - k;
        self.mat(from);
        let src = self.nat(from);
        let dst = (self.nl + self.ctl[idx].height) as u32;
        let is_loop = self.ctl[idx].kind == Kind::Loop;
        let start = self.ctl[idx].start as u32;
        if k == 0 || src == dst {
            let at = self.jump(cond, true);
            if is_loop {
                self.m.code[at].b = start | BACK;
            } else {
                self.ctl[idx].fixes.push(Fix::Code(at));
            }
        } else {
            self.m.brs.push(Br { pc: if is_loop { start | BACK } else { 0 }, src, dst, keep: k as u32 });
            let bi = self.m.brs.len() as u32 - 1;
            match cond {
                None => self.emit(K::Br, 0, 0, bi),
                Some((e, pos)) => {
                    let c = self.src(e, pos);
                    self.emit(K::BrIf, c, 0, bi);
                }
            }
            if !is_loop {
                self.ctl[idx].fixes.push(Fix::Br(bi as usize));
            }
        }
        Ok(())
    }
    fn block_type(&mut self, r: &mut R) -> Result<(Vec<Ty>, Vec<Ty>), String> {
        let b = *r.b.get(r.p).ok_or("the code ends early")?;
        if b == 0x40 {
            r.p += 1;
            return Ok((Vec::new(), Vec::new()));
        }
        if matches!(b, 0x7f | 0x7e | 0x7d | 0x7c | 0x70 | 0x6f | 0x7b) {
            return Ok((Vec::new(), vec![r.valtype()?]));
        }
        let t = r.signed(33)?;
        let t = self.m.types.get(t as usize).ok_or("a block of a type that is not there")?;
        Ok((t.params.clone(), t.results.clone()))
    }
    fn open(&mut self, kind: Kind, params: Vec<Ty>, results: Vec<Ty>, jump: Option<usize>) -> Result<(), String> {
        self.mat(0);
        self.pop_all(&params)?;
        let height = self.ops.len();
        let unreachable = !self.live();
        for p in &params {
            self.push(*p);
        }
        let start = self.m.code.len();
        self.ctl.push(Ctl { kind, params, results, height, unreachable, start, fixes: Vec::new(), jump });
        Ok(())
    }
    fn patch(&mut self, fixes: Vec<Fix>, to: usize) {
        for f in fixes {
            match f {
                Fix::Code(pc) => self.m.code[pc].b = to as u32,
                Fix::Br(i) => self.m.brs[i].pc = to as u32,
            }
        }
    }
    fn memarg(&mut self, r: &mut R, most: u32) -> Result<u32, String> {
        if self.m.memory.is_none() {
            return Err("a memory instruction without a memory".to_string());
        }
        let align = r.u32()?;
        if align & 0x40 != 0 {
            return Err("an instruction for another memory (not taken)".to_string());
        }
        if align > most {
            return Err("an alignment beyond the access".to_string());
        }
        r.u32()
    }
    fn load(&mut self, r: &mut R, most: u32, t: Ty, k: K) -> Result<(), String> {
        let o = self.memarg(r, most)?;
        let (e, pos) = self.pop_t(Ty::I32)?;
        if self.live() {
            let d = self.nat(pos);
            // the address just made into this slot by adding or shifting: the load does it itself
            let own = match k {
                K::I32Load => Some((K::I32LoadX, K::I32LoadI)),
                K::I32Load8U => Some((K::I32Load8UX, K::I32Load8UI)),
                K::I32Load8S => Some((K::I32Load8SX, K::I32Load8SI)),
                K::I32Load16U => Some((K::I32Load16UX, K::I32Load16UI)),
                K::I32Load16S => Some((K::I32Load16SX, K::I32Load16SI)),
                K::I64Load => Some((K::I64LoadX, K::I64LoadI)),
                _ => None,
            };
            if let (Some((kx, ki)), 0, Loc::Slot, Some(i)) = (own, o, e.loc, self.producer(pos)) {
                let d = d as u16;
                let p = self.m.code[i];
                let made = match p.k {
                    K::I32Add => {
                        // one of the two was a byte just loaded the same way: both loads in one
                        let inner = [(p.a as u32, p.b), (p.b, p.a as u32)].iter().find_map(|(x, y)| {
                            let j = self.before(i, *x)?;
                            let q = self.m.code[j];
                            if k == K::I32Load8U && q.k == K::I32Load8UX && q.c == 0 && x != y {
                                Some((j, q, *y))
                            } else {
                                None
                            }
                        });
                        if let Some((j, q, y)) = inner {
                            self.m.code.pop();
                            self.becomes(j, Ins { k: K::I32Load8UXX, d, a: q.a, c: y as u16, b: q.b });
                            self.push(t);
                            return Ok(());
                        }
                        Some(Ins { k: kx, d, a: p.a, c: 0, b: p.b })
                    }
                    K::I32AddShl => Some(Ins { k: kx, d, a: p.a, c: p.c, b: p.b }),
                    K::I32ShlI => Some(Ins { k: ki, d, a: p.a, c: (p.b & 31) as u16, b: 0 }),
                    K::I32AddI => {
                        if let Some(j) = self.before(i, p.a as u32) {
                            let q = self.m.code[j];
                            if q.k == K::I32ShlI {
                                self.m.code.pop();
                                self.becomes(j, Ins { k: ki, d, a: q.a, c: (q.b & 31) as u16, b: p.b });
                                self.push(t);
                                return Ok(());
                            }
                        }
                        Some(Ins { k: ki, d, a: p.a, c: 0, b: p.b })
                    }
                    _ => None,
                };
                if let Some(ins) = made {
                    self.becomes(i, ins);
                    self.push(t);
                    return Ok(());
                }
            }
            let a = self.src(e, pos);
            self.emit_val(k, d, a, o);
        }
        self.push(t);
        Ok(())
    }
    fn store(&mut self, r: &mut R, most: u32, t: Ty, k: K) -> Result<(), String> {
        let o = self.memarg(r, most)?;
        let (v, pv) = self.pop_t(t)?;
        let (a, pa) = self.pop_t(Ty::I32)?;
        if self.live() {
            let vs = self.src(v, pv);
            let as_ = self.src(a, pa);
            self.emit(k, vs, as_, o);
        }
        Ok(())
    }
    fn un(&mut self, a: Ty, out: Ty, k: K) -> Result<(), String> {
        let (e, pos) = self.pop_t(a)?;
        if self.live() {
            let s = self.src(e, pos);
            let d = self.nat(pos);
            self.emit_val(k, d, s, 0);
        }
        self.push(out);
        Ok(())
    }
    fn bin(&mut self, a: Ty, out: Ty, k: K) -> Result<(), String> {
        let (mut eb, mut pb) = self.pop_t(a)?;
        let (mut ea, mut pa) = self.pop_t(a)?;
        if self.live() {
            let d = self.nat(pa);
            if let Some((ki, wide, swap)) = imm_of(k) {
                if swap {
                    // a constant first: the two change places (and each keeps its own slot)
                    if let (Loc::Const(_), false) = (ea.loc, matches!(eb.loc, Loc::Const(_))) {
                        std::mem::swap(&mut ea, &mut eb);
                        std::mem::swap(&mut pa, &mut pb);
                    }
                }
                if let Loc::Const(v) = eb.loc {
                    // a 64-bit constant goes in only if it is a 32-bit one widened
                    let fits = !wide || (v as i64) == (v as u32 as i32 as i64);
                    if fits {
                        // bits picked out of a number: shifted down, then masked
                        if let (K::I32And, Loc::Slot, Some(i)) = (k, ea.loc, self.producer(pa)) {
                            let p = self.m.code[i];
                            if p.k == K::I32ShrUI {
                                self.becomes(i, Ins { k: K::I32Bits, d: d as u16, a: p.a, c: (p.b & 31) as u16, b: v as u32 });
                                self.push(out);
                                return Ok(());
                            }
                        }
                        let sa = self.src(ea, pa);
                        self.emit_val(ki, d, sa, v as u32);
                        self.push(out);
                        return Ok(());
                    }
                }
            }
            // a sum of which one side was just shifted (an index into an array), or multiplied
            let (with, made) = match k {
                K::I32Add => (K::I32ShlI, K::I32AddShl),
                K::F32Add => (K::F32Mul, K::F32MulAdd),
                _ => (K::Unreachable, K::Unreachable),
            };
            if made != K::Unreachable {
                for (x, px, y, py) in [(eb, pb, ea, pa), (ea, pa, eb, pb)] {
                    let Some(i) = (if x.loc == Loc::Slot { self.producer(px) } else { None }) else { continue };
                    let p = self.m.code[i];
                    let other = match y.loc {
                        Loc::Slot => self.nat(py),
                        Loc::Local(l) => l,
                        Loc::Const(_) => continue,
                    };
                    if p.k != with {
                        continue;
                    }
                    let ins = if made == K::I32AddShl {
                        Ins { k: made, d: d as u16, a: other as u16, c: (p.b & 31) as u16, b: p.a as u32 }
                    } else {
                        Ins { k: made, d: d as u16, a: p.a, c: other as u16, b: p.b }
                    };
                    self.becomes(i, ins);
                    self.push(out);
                    return Ok(());
                }
            }
            let sa = self.src(ea, pa);
            let sb = self.src(eb, pb);
            self.emit_val(k, d, sa, sb);
        }
        self.push(out);
        Ok(())
    }
    /// The data segments' number, from the data count section before the code.
    fn data_count(&self) -> usize {
        self.m.data_count as usize
    }
}

fn compile(m: &mut Module, ty: u32, body: &[u8], has_count: bool) -> Result<(), String> {
    let fty = m.types[ty as usize].clone();
    let mut r = R::new(body);
    let mut locals: Vec<Ty> = fty.params.clone();
    for _ in 0..r.u32()? {
        let n = r.u32()? as usize;
        let t = r.valtype()?;
        if locals.len() + n > MAX_LOCALS {
            return Err("too many locals".to_string());
        }
        locals.extend(std::iter::repeat(t).take(n));
    }
    let pc0 = m.code.len();
    let nparams = fty.params.len() as u32;
    let nresults = fty.results.len() as u32;
    let nl = locals.len();
    let mut c = C { m, ops: Vec::new(), ctl: Vec::new(), locals, nl, max: 0, has_count, landing: pc0, last_val: None, clean: 0 };
    c.ctl.push(Ctl { kind: Kind::Func, params: Vec::new(), results: fty.results.clone(), height: 0, unreachable: false, start: pc0, fixes: Vec::new(), jump: None });
    while !c.ctl.is_empty() {
        let op = r.byte()?;
        step(&mut c, &mut r, op)?;
    }
    if !r.end() {
        return Err("code after the function's end".to_string());
    }
    let max = c.max as u32;
    if nl + max as usize + 2 > FRAME {
        return Err("a function with more than 65536 values at once".to_string());
    }
    m.funcs.push(Func { ty, pc: pc0 as u32, params: nparams, results: nresults, locals: nl as u32, max: max + 2 });
    Ok(())
}

fn step(c: &mut C, r: &mut R, op: u8) -> Result<(), String> {
    use Ty::*;
    match op {
        0x00 => {
            c.emit(K::Unreachable, 0, 0, 0);
            c.unreachable();
        }
        0x01 => {}
        0x02 | 0x03 => {
            let (p, res) = c.block_type(r)?;
            let kind = if op == 0x02 { Kind::Block } else { Kind::Loop };
            c.open(kind, p, res, None)?;
            if kind == Kind::Loop {
                c.mark();
            }
        }
        0x04 => {
            let (p, res) = c.block_type(r)?;
            let cond = c.pop_t(I32)?;
            let live = c.live();
            // the values beneath go to their slots first: both arms find them there
            c.mat(0);
            let at = if live { Some(c.jump(Some(cond), false)) } else { None };
            c.open(Kind::If, p, res, at)?;
            c.mark();
        }
        0x05 => {
            let (kind, results, height, params) = match c.ctl.last() {
                Some(t) => (t.kind, t.results.clone(), t.height, t.params.clone()),
                None => return Err("else outside an if".to_string()),
            };
            if kind != Kind::If {
                return Err("else outside an if".to_string());
            }
            c.mat(height);
            c.pop_all(&results)?;
            if c.ops.len() != height {
                return Err("values left over at else".to_string());
            }
            if c.live() {
                c.emit(K::Jump, 0, 0, 0);
                let pc = c.m.code.len() - 1;
                if let Some(t) = c.ctl.last_mut() {
                    t.fixes.push(Fix::Code(pc));
                }
            }
            let to = c.m.code.len();
            let jump = match c.ctl.last_mut() {
                Some(t) => {
                    t.kind = Kind::Else;
                    // the else-part is reached when the if was
                    t.unreachable = t.jump.is_none();
                    t.jump.take()
                }
                None => None,
            };
            if let Some(j) = jump {
                c.patch(vec![Fix::Code(j)], to);
            }
            for p in params {
                c.push(p);
            }
            c.mark();
        }
        0x0b => {
            let (results, height, kind, params) = match c.ctl.last() {
                Some(t) => (t.results.clone(), t.height, t.kind, t.params.clone()),
                None => return Err("end with nothing open".to_string()),
            };
            c.mat(height);
            let live = c.live();
            c.pop_all(&results)?;
            if c.ops.len() != height {
                return Err(format!("{} value(s) left over at the end of a block", c.ops.len() - height));
            }
            if kind == Kind::If && params != results {
                return Err("an if without else whose values differ".to_string());
            }
            let t = c.ctl.pop().ok_or("end with nothing open")?;
            let to = c.m.code.len();
            if let Some(j) = t.jump {
                c.patch(vec![Fix::Code(j)], to);
            }
            let landed = !t.fixes.is_empty();
            c.patch(t.fixes, to);
            c.mark();
            if kind == Kind::Func {
                // the values are in the first slots after the locals, whether they were left
                // there or a branch to the function's end brought them
                if live || landed {
                    let src = c.nat(0) as u16;
                    c.m.code.push(Ins { k: K::Return, d: 0, a: src, c: 0, b: results.len() as u32 });
                }
                return Ok(());
            }
            for res in results {
                c.push(res);
            }
        }
        0x0c => {
            let d = r.u32()?;
            let (types, _) = c.label(d)?;
            let n = types.len();
            let saved: Vec<E> = c.ops[c.ops.len().saturating_sub(n)..].to_vec();
            c.pop_all(&types)?;
            for (i, t) in types.iter().enumerate() {
                let loc = saved.get(i).map(|e| e.loc).unwrap_or(Loc::Slot);
                c.push_loc(*t, loc);
            }
            c.branch(d, None)?;
            c.unreachable();
        }
        0x0d => {
            let d = r.u32()?;
            let cond = c.pop_t(I32)?;
            let (types, _) = c.label(d)?;
            let n = types.len();
            // the kept values stay where they are (a local or a constant may stay one)
            let saved: Vec<E> = c.ops[c.ops.len().saturating_sub(n)..].to_vec();
            c.pop_all(&types)?;
            for (i, t) in types.iter().enumerate() {
                let loc = saved.get(i).map(|e| e.loc).unwrap_or(Loc::Slot);
                c.push_loc(*t, loc);
            }
            c.branch(d, Some(cond))?;
        }
        0x0e => {
            let n = r.u32()? as usize;
            if n > 1 << 20 {
                return Err("a branch table too big".to_string());
            }
            let mut ds = Vec::with_capacity(n + 1);
            for _ in 0..=n {
                ds.push(r.u32()?);
            }
            let (ie, ipos) = c.pop_t(I32)?;
            let (dt, _) = c.label(ds[n])?;
            let arity = dt.len();
            for d in &ds {
                let (types, _) = c.label(*d)?;
                if types.len() != arity {
                    return Err("a branch table whose labels differ".to_string());
                }
                let saved: Vec<E> = c.ops[c.ops.len().saturating_sub(arity)..].to_vec();
                c.pop_all(&types)?;
                for (i, t) in types.iter().enumerate() {
                    let loc = saved.get(i).map(|e| e.loc).unwrap_or(Loc::Slot);
                    c.push_loc(*t, loc);
                }
            }
            if c.live() {
                let is = c.src(ie, ipos);
                let from = c.ops.len() - arity;
                c.mat(from);
                let src = c.nat(from);
                let start = c.m.brs.len();
                for d in &ds {
                    let (_, idx) = c.label(*d)?;
                    let dst = (c.nl + c.ctl[idx].height) as u32;
                    let is_loop = c.ctl[idx].kind == Kind::Loop;
                    let pc = if is_loop { c.ctl[idx].start as u32 | BACK } else { 0 };
                    c.m.brs.push(Br { pc, src, dst, keep: arity as u32 });
                    if !is_loop {
                        let bi = c.m.brs.len() - 1;
                        c.ctl[idx].fixes.push(Fix::Br(bi));
                    }
                }
                c.emit_c(K::BrTable, is, n as u32 & 0xffff, n as u32 >> 16, start as u32);
            }
            c.unreachable();
        }
        0x0f => {
            let res = c.ctl[0].results.clone();
            let n = res.len();
            if c.live() {
                if c.ops.len() < n + c.ctl.last().map(|t| t.height).unwrap_or(0) {
                    return Err("a value is missing".to_string());
                }
                let from = c.ops.len() - n;
                c.mat(from);
                let src = c.nat(from);
                c.emit(K::Return, 0, src, n as u32);
            }
            c.pop_all(&res)?;
            c.unreachable();
        }
        0x10 => {
            let f = r.u32()?;
            let ty = c.m.func_types.get(f as usize).copied().ok_or("a call to a function that is not there")?;
            let t = c.m.types[ty as usize].clone();
            let np = t.params.len();
            if c.live() {
                let have = c.ops.len() - c.ctl.last().map(|x| x.height).unwrap_or(0);
                if have >= np {
                    let from = c.ops.len() - np;
                    c.mat(from);
                }
            }
            let base = c.nat(c.ops.len().saturating_sub(np));
            c.pop_all(&t.params)?;
            let ni = c.m.imports.len() as u32;
            if f < ni {
                c.emit(K::CallHost, 0, base, f);
            } else {
                c.emit(K::Call, 0, base, f - ni);
            }
            for x in t.results {
                c.push(x);
            }
        }
        0x11 => {
            let ty = r.u32()?;
            let table = r.u32()?;
            if table as usize >= c.m.tables.len() {
                return Err("an indirect call through a table that is not there".to_string());
            }
            let t = c.m.types.get(ty as usize).cloned().ok_or("an indirect call of a type that is not there")?;
            let (ie, ipos) = c.pop_t(I32)?;
            let np = t.params.len();
            let mut is = 0;
            if c.live() {
                is = c.src(ie, ipos);
                let have = c.ops.len() - c.ctl.last().map(|x| x.height).unwrap_or(0);
                if have >= np {
                    let from = c.ops.len() - np;
                    c.mat(from);
                }
                // (an index in a slot the arguments' copies may have overwritten: none can be,
                // it was above them)
            }
            let base = c.nat(c.ops.len().saturating_sub(np));
            c.pop_all(&t.params)?;
            let canon = c.m.canon[ty as usize];
            c.m.inds.push((canon, table));
            let ii = c.m.inds.len() as u32 - 1;
            c.emit(K::CallIndirect, is, base, ii);
            for x in t.results {
                c.push(x);
            }
        }
        0x12 | 0x13 => return Err("tail calls (not taken)".to_string()),
        0x1a => {
            c.pop()?;
        }
        0x1b | 0x1c => {
            let ty = if op == 0x1c {
                if r.u32()? != 1 {
                    return Err("a select of other than one type".to_string());
                }
                Some(r.valtype()?)
            } else {
                None
            };
            let (ce, cp) = c.pop_t(I32)?;
            let (be, bp) = match ty {
                Some(t) => c.pop_t(t)?,
                None => c.pop()?,
            };
            let (ae, ap) = match ty {
                Some(t) => c.pop_t(t)?,
                None => c.pop()?,
            };
            if ty.is_none() {
                if (ae.t != Any && !is_num(ae.t)) || (be.t != Any && !is_num(be.t)) {
                    return Err("a select of references needs its type".to_string());
                }
                if ae.t != be.t && ae.t != Any && be.t != Any {
                    return Err("a select of two types".to_string());
                }
            }
            let out = ty.unwrap_or(if ae.t == Any { be.t } else { ae.t });
            if c.live() {
                let cs = c.src(ce, cp);
                let bs = c.src(be, bp);
                let d = c.nat(ap);
                c.put(ae, ap, d);
                c.emit_val(K::Select, d, cs, bs);
            }
            c.push(out);
        }
        0x20 => {
            let l = r.u32()?;
            let t = *c.locals.get(l as usize).ok_or("a local that is not there")?;
            c.push_loc(t, Loc::Local(l));
        }
        0x21 | 0x22 => {
            let l = r.u32()?;
            let t = *c.locals.get(l as usize).ok_or("a local that is not there")?;
            let (e, pos) = c.pop_t(t)?;
            if c.live() {
                // values still reading the local take its old value first
                c.mat_local(l);
                match e.loc {
                    Loc::Local(x) if x == l => {}
                    Loc::Slot => match c.producer(pos) {
                        Some(i) => {
                            c.m.code[i].d = l as u16;
                            c.last_val = None;
                        }
                        None => {
                            let s = c.nat(pos);
                            c.emit(K::Copy, l, s, 0);
                        }
                    },
                    _ => {
                        c.put(e, pos, l);
                        c.last_val = None;
                    }
                }
            }
            if op == 0x22 {
                c.push_loc(t, Loc::Local(l));
            }
        }
        0x23 => {
            let g = r.u32()?;
            let t = c.m.globals.get(g as usize).ok_or("a global that is not there")?.ty;
            let d = c.nat(c.ops.len());
            c.emit_val(K::GlobalGet, d, 0, g);
            c.push(t);
        }
        0x24 => {
            let g = r.u32()?;
            let gl = c.m.globals.get(g as usize).cloned().ok_or("a global that is not there")?;
            if !gl.mutable {
                return Err("a write to a global that may not change".to_string());
            }
            let (e, pos) = c.pop_t(gl.ty)?;
            if c.live() {
                let s = c.src(e, pos);
                c.emit(K::GlobalSet, 0, s, g);
            }
        }
        0x25 | 0x26 => {
            let t = r.u32()?;
            if t as usize >= c.m.tables.len() {
                return Err("a table that is not there".to_string());
            }
            if op == 0x25 {
                let (e, pos) = c.pop_t(I32)?;
                if c.live() {
                    let d = c.nat(pos);
                    c.put(e, pos, d);
                    c.emit_val(K::TableGet, d, 0, t);
                }
                c.push(Func);
            } else {
                let have = c.ops.len() - c.ctl.last().map(|x| x.height).unwrap_or(0);
                if c.live() && have >= 2 {
                    let from = c.ops.len() - 2;
                    c.mat(from);
                }
                let base = c.nat(c.ops.len().saturating_sub(2));
                c.pop()?;
                c.pop_t(I32)?;
                c.emit(K::TableSet, base, 0, t);
            }
        }
        0x28 => c.load(r, 2, I32, K::I32Load)?,
        0x29 => c.load(r, 3, I64, K::I64Load)?,
        0x2a => c.load(r, 2, F32, K::I32Load)?,
        0x2b => c.load(r, 3, F64, K::I64Load)?,
        0x2c => c.load(r, 0, I32, K::I32Load8S)?,
        0x2d => c.load(r, 0, I32, K::I32Load8U)?,
        0x2e => c.load(r, 1, I32, K::I32Load16S)?,
        0x2f => c.load(r, 1, I32, K::I32Load16U)?,
        0x30 => c.load(r, 0, I64, K::I64Load8S)?,
        0x31 => c.load(r, 0, I64, K::I64Load8U)?,
        0x32 => c.load(r, 1, I64, K::I64Load16S)?,
        0x33 => c.load(r, 1, I64, K::I64Load16U)?,
        0x34 => c.load(r, 2, I64, K::I64Load32S)?,
        0x35 => c.load(r, 2, I64, K::I32Load)?,
        0x36 => c.store(r, 2, I32, K::I32Store)?,
        0x37 => c.store(r, 3, I64, K::I64Store)?,
        0x38 => c.store(r, 2, F32, K::I32Store)?,
        0x39 => c.store(r, 3, F64, K::I64Store)?,
        0x3a => c.store(r, 0, I32, K::I32Store8)?,
        0x3b => c.store(r, 1, I32, K::I32Store16)?,
        0x3c => c.store(r, 0, I64, K::I32Store8)?,
        0x3d => c.store(r, 1, I64, K::I32Store16)?,
        0x3e => c.store(r, 2, I64, K::I64Store32)?,
        0x3f | 0x40 => {
            if r.byte()? != 0 || c.m.memory.is_none() {
                return Err("memory.size or memory.grow without the memory".to_string());
            }
            if op == 0x40 {
                let (e, pos) = c.pop_t(I32)?;
                if c.live() {
                    let s = c.src(e, pos);
                    let d = c.nat(pos);
                    c.emit_val(K::MemoryGrow, d, s, 0);
                }
            } else {
                let d = c.nat(c.ops.len());
                c.emit_val(K::MemorySize, d, 0, 0);
            }
            c.push(I32);
        }
        0x41 => {
            let v = r.i32()?;
            c.push_loc(I32, Loc::Const(v as u32 as u64));
        }
        0x42 => {
            let v = r.i64()? as u64;
            c.push_loc(I64, Loc::Const(v));
        }
        0x43 => {
            let v = r.f32()?;
            c.push_loc(F32, Loc::Const(v as u64));
        }
        0x44 => {
            let v = r.f64()?;
            c.push_loc(F64, Loc::Const(v));
        }
        0x45 => c.un(I32, I32, K::I32Eqz)?,
        0x46..=0x4f => {
            let ks = [K::I32Eq, K::I32Ne, K::I32LtS, K::I32LtU, K::I32GtS, K::I32GtU, K::I32LeS, K::I32LeU, K::I32GeS, K::I32GeU];
            c.bin(I32, I32, ks[(op - 0x46) as usize])?
        }
        0x50 => c.un(I64, I32, K::I64Eqz)?,
        0x51..=0x5a => {
            let ks = [K::I64Eq, K::I64Ne, K::I64LtS, K::I64LtU, K::I64GtS, K::I64GtU, K::I64LeS, K::I64LeU, K::I64GeS, K::I64GeU];
            c.bin(I64, I32, ks[(op - 0x51) as usize])?
        }
        0x5b..=0x60 => {
            let ks = [K::F32Eq, K::F32Ne, K::F32Lt, K::F32Gt, K::F32Le, K::F32Ge];
            c.bin(F32, I32, ks[(op - 0x5b) as usize])?
        }
        0x61..=0x66 => {
            let ks = [K::F64Eq, K::F64Ne, K::F64Lt, K::F64Gt, K::F64Le, K::F64Ge];
            c.bin(F64, I32, ks[(op - 0x61) as usize])?
        }
        0x67..=0x69 => {
            let ks = [K::I32Clz, K::I32Ctz, K::I32Popcnt];
            c.un(I32, I32, ks[(op - 0x67) as usize])?
        }
        0x6a..=0x78 => {
            let ks = [K::I32Add, K::I32Sub, K::I32Mul, K::I32DivS, K::I32DivU, K::I32RemS, K::I32RemU, K::I32And, K::I32Or, K::I32Xor, K::I32Shl, K::I32ShrS, K::I32ShrU, K::I32Rotl, K::I32Rotr];
            c.bin(I32, I32, ks[(op - 0x6a) as usize])?
        }
        0x79..=0x7b => {
            let ks = [K::I64Clz, K::I64Ctz, K::I64Popcnt];
            c.un(I64, I64, ks[(op - 0x79) as usize])?
        }
        0x7c..=0x8a => {
            let ks = [K::I64Add, K::I64Sub, K::I64Mul, K::I64DivS, K::I64DivU, K::I64RemS, K::I64RemU, K::I64And, K::I64Or, K::I64Xor, K::I64Shl, K::I64ShrS, K::I64ShrU, K::I64Rotl, K::I64Rotr];
            c.bin(I64, I64, ks[(op - 0x7c) as usize])?
        }
        0x8b..=0x91 => {
            let ks = [K::F32Abs, K::F32Neg, K::F32Ceil, K::F32Floor, K::F32Trunc, K::F32Nearest, K::F32Sqrt];
            c.un(F32, F32, ks[(op - 0x8b) as usize])?
        }
        0x92..=0x98 => {
            let ks = [K::F32Add, K::F32Sub, K::F32Mul, K::F32Div, K::F32Min, K::F32Max, K::F32Copysign];
            c.bin(F32, F32, ks[(op - 0x92) as usize])?
        }
        0x99..=0x9f => {
            let ks = [K::F64Abs, K::F64Neg, K::F64Ceil, K::F64Floor, K::F64Trunc, K::F64Nearest, K::F64Sqrt];
            c.un(F64, F64, ks[(op - 0x99) as usize])?
        }
        0xa0..=0xa6 => {
            let ks = [K::F64Add, K::F64Sub, K::F64Mul, K::F64Div, K::F64Min, K::F64Max, K::F64Copysign];
            c.bin(F64, F64, ks[(op - 0xa0) as usize])?
        }
        0xa7 => c.un(I64, I32, K::I32WrapI64)?,
        0xa8 => c.un(F32, I32, K::I32TruncF32S)?,
        0xa9 => c.un(F32, I32, K::I32TruncF32U)?,
        0xaa => c.un(F64, I32, K::I32TruncF64S)?,
        0xab => c.un(F64, I32, K::I32TruncF64U)?,
        0xac => c.un(I32, I64, K::I64ExtendI32S)?,
        0xad => {
            // an i32 sits zero-extended in its slot already: only the type changes
            let (e, pos) = c.pop_t(I32)?;
            let _ = pos;
            c.push_loc(I64, match e.loc {
                Loc::Const(v) => Loc::Const(v as u32 as u64),
                l => l,
            });
        }
        0xae => c.un(F32, I64, K::I64TruncF32S)?,
        0xaf => c.un(F32, I64, K::I64TruncF32U)?,
        0xb0 => c.un(F64, I64, K::I64TruncF64S)?,
        0xb1 => c.un(F64, I64, K::I64TruncF64U)?,
        0xb2 => c.un(I32, F32, K::F32ConvertI32S)?,
        0xb3 => c.un(I32, F32, K::F32ConvertI32U)?,
        0xb4 => c.un(I64, F32, K::F32ConvertI64S)?,
        0xb5 => c.un(I64, F32, K::F32ConvertI64U)?,
        0xb6 => c.un(F64, F32, K::F32DemoteF64)?,
        0xb7 => c.un(I32, F64, K::F64ConvertI32S)?,
        0xb8 => c.un(I32, F64, K::F64ConvertI32U)?,
        0xb9 => c.un(I64, F64, K::F64ConvertI64S)?,
        0xba => c.un(I64, F64, K::F64ConvertI64U)?,
        0xbb => c.un(F32, F64, K::F64PromoteF32)?,
        // reinterpretations: the same bits, another type; nothing to run
        0xbc..=0xbf => {
            let (from, to) = match op {
                0xbc => (F32, I32),
                0xbd => (F64, I64),
                0xbe => (I32, F32),
                _ => (I64, F64),
            };
            let (e, _) = c.pop_t(from)?;
            c.push_loc(to, e.loc);
        }
        0xc0 => c.un(I32, I32, K::I32Extend8S)?,
        0xc1 => c.un(I32, I32, K::I32Extend16S)?,
        0xc2 => c.un(I64, I64, K::I64Extend8S)?,
        0xc3 => c.un(I64, I64, K::I64Extend16S)?,
        0xc4 => c.un(I64, I64, K::I64Extend32S)?,
        0xd0 => {
            let t = r.valtype()?;
            if t != Func && t != Extern {
                return Err("ref.null of a value type".to_string());
            }
            c.push_loc(t, Loc::Const(NULL));
        }
        0xd1 => {
            let (e, pos) = c.pop()?;
            if is_num(e.t) {
                return Err("ref.is_null of a number".to_string());
            }
            if c.live() {
                let s = c.src(e, pos);
                let d = c.nat(pos);
                c.emit_val(K::RefIsNull, d, s, 0);
            }
            c.push(I32);
        }
        0xd2 => {
            let f = r.u32()?;
            if f as usize >= c.m.func_types.len() {
                return Err("ref.func of a function that is not there".to_string());
            }
            if !c.m.refs[f as usize] {
                return Err("ref.func of a function not declared for it".to_string());
            }
            c.push_loc(Func, Loc::Const(f as u64));
        }
        0xfc => {
            let sub = r.u32()?;
            match sub {
                0 => c.un(F32, I32, K::I32TruncSatF32S)?,
                1 => c.un(F32, I32, K::I32TruncSatF32U)?,
                2 => c.un(F64, I32, K::I32TruncSatF64S)?,
                3 => c.un(F64, I32, K::I32TruncSatF64U)?,
                4 => c.un(F32, I64, K::I64TruncSatF32S)?,
                5 => c.un(F32, I64, K::I64TruncSatF32U)?,
                6 => c.un(F64, I64, K::I64TruncSatF64S)?,
                7 => c.un(F64, I64, K::I64TruncSatF64U)?,
                8 | 10 | 11 | 12 | 14 | 17 => {
                    let (k, seg, extra) = match sub {
                        8 => {
                            let seg = r.u32()?;
                            if r.byte()? != 0 || c.m.memory.is_none() || !c.has_count || seg as usize >= c.data_count() {
                                return Err("memory.init without the memory, the data count or the segment".to_string());
                            }
                            (K::MemoryInit, seg, 0)
                        }
                        10 => {
                            if r.byte()? != 0 || r.byte()? != 0 || c.m.memory.is_none() {
                                return Err("memory.copy without the memory".to_string());
                            }
                            (K::MemoryCopy, 0, 0)
                        }
                        11 => {
                            if r.byte()? != 0 || c.m.memory.is_none() {
                                return Err("memory.fill without the memory".to_string());
                            }
                            (K::MemoryFill, 0, 0)
                        }
                        12 => {
                            let e = r.u32()?;
                            let t = r.u32()?;
                            if e as usize >= c.m.elems.len() || t as usize >= c.m.tables.len() {
                                return Err("table.init of what is not there".to_string());
                            }
                            (K::TableInit, t, e)
                        }
                        14 => {
                            let a = r.u32()?;
                            let b = r.u32()?;
                            if a as usize >= c.m.tables.len() || b as usize >= c.m.tables.len() {
                                return Err("table.copy of what is not there".to_string());
                            }
                            (K::TableCopy, a, b)
                        }
                        _ => {
                            let t = r.u32()?;
                            if t as usize >= c.m.tables.len() {
                                return Err("a table that is not there".to_string());
                            }
                            (K::TableFill, t, 0)
                        }
                    };
                    let have = c.ops.len() - c.ctl.last().map(|x| x.height).unwrap_or(0);
                    if c.live() && have >= 3 {
                        let from = c.ops.len() - 3;
                        c.mat(from);
                    }
                    let base = c.nat(c.ops.len().saturating_sub(3));
                    c.pop_t(I32)?;
                    if sub == 17 {
                        c.pop()?;
                    } else {
                        c.pop_t(I32)?;
                    }
                    c.pop_t(I32)?;
                    // (the first index: a segment or a table; the second, a table or a segment)
                    if seg > 0xffff && matches!(k, K::TableCopy | K::TableInit) {
                        return Err("too many tables".to_string());
                    }
                    if matches!(k, K::TableCopy | K::TableInit) {
                        c.emit_c(k, base, 0, seg, extra);
                    } else {
                        c.emit(k, base, 0, seg);
                    }
                }
                9 => {
                    let seg = r.u32()?;
                    if !c.has_count || seg as usize >= c.data_count() {
                        return Err("data.drop without the data count or the segment".to_string());
                    }
                    c.emit(K::DataDrop, 0, 0, seg);
                }
                13 => {
                    let e = r.u32()?;
                    if e as usize >= c.m.elems.len() {
                        return Err("elem.drop of what is not there".to_string());
                    }
                    c.emit(K::ElemDrop, 0, 0, e);
                }
                15 => {
                    let t = r.u32()?;
                    if t as usize >= c.m.tables.len() {
                        return Err("a table that is not there".to_string());
                    }
                    let have = c.ops.len() - c.ctl.last().map(|x| x.height).unwrap_or(0);
                    if c.live() && have >= 2 {
                        let from = c.ops.len() - 2;
                        c.mat(from);
                    }
                    let base = c.nat(c.ops.len().saturating_sub(2));
                    c.pop_t(I32)?;
                    c.pop()?;
                    c.emit_val(K::TableGrow, base, 0, t);
                    c.push(I32);
                }
                16 => {
                    let t = r.u32()?;
                    if t as usize >= c.m.tables.len() {
                        return Err("a table that is not there".to_string());
                    }
                    let d = c.nat(c.ops.len());
                    c.emit_val(K::TableSize, d, 0, t);
                    c.push(I32);
                }
                _ => return Err(format!("an unknown instruction 0xfc {}", sub)),
            }
        }
        0xfd => return Err("SIMD (not taken)".to_string()),
        0xfe => return Err("threads (not taken)".to_string()),
        0x06..=0x0a | 0x18 | 0x19 => return Err("exceptions (not taken)".to_string()),
        _ => return Err(format!("an unknown instruction 0x{:02x}", op)),
    }
    Ok(())
}


// ------------------------------------------------------------------------- running

/// What a module may call: the host resolves each import by name and type (or refuses it,
/// and the module does not load), then answers the calls.
pub trait Host {
    fn resolve(&mut self, module: &str, name: &str, ty: &FuncType) -> Option<u32>;
    /// `args` as the module passed them; `res` to fill (as many as the type gives). `inst` is
    /// the calling instance: its memory is the only memory the host may touch on its behalf,
    /// and the host may call the module again through it before it answers.
    fn call(&mut self, inst: &mut Instance, id: u32, args: &[u64], res: &mut [u64]) -> Result<(), Trap>;
}

const NULL: u64 = u64::MAX;

#[derive(Clone, Copy)]
struct Frame {
    pc: u32,
    fp: u32,
}

pub struct Instance {
    pub module: Arc<Module>,
    pub mem: Vec<u8>,
    mem_max: usize,
    pub globals: Vec<u64>,
    tables: Vec<Vec<u64>>,
    table_max: Vec<u32>,
    elem_gone: Vec<bool>,
    data_gone: Vec<bool>,
    host_ids: Vec<u32>,
    /// which results of each import are 32 bits wide (kept zero above, as every slot is)
    host_narrow: Vec<u8>,
    stack: Vec<u64>,
    frames: Vec<Frame>,
    /// the first slot of the stack no running function uses (a call made from outside, or by
    /// the host while the module waits for it, runs above it)
    top: usize,
    /// set from another thread: the run stops at its next loop turn or call
    pub stop: Arc<AtomicBool>,
}

fn f32v(v: u64) -> f32 {
    f32::from_bits(v as u32)
}
fn f64v(v: u64) -> f64 {
    f64::from_bits(v)
}
fn b32(x: f32) -> u64 {
    x.to_bits() as u64
}
fn b64(x: f64) -> u64 {
    x.to_bits()
}
fn fmin32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == b {
        f32::from_bits(a.to_bits() | b.to_bits())
    } else if a < b {
        a
    } else {
        b
    }
}
fn fmax32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == b {
        f32::from_bits(a.to_bits() & b.to_bits())
    } else if a > b {
        a
    } else {
        b
    }
}
fn fmin64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        f64::from_bits(a.to_bits() | b.to_bits())
    } else if a < b {
        a
    } else {
        b
    }
}
fn fmax64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        f64::from_bits(a.to_bits() & b.to_bits())
    } else if a > b {
        a
    } else {
        b
    }
}
/// Round to the nearest whole number, a half to the even one.
fn near64(x: f64) -> f64 {
    if !x.is_finite() || x.abs() >= 4503599627370496.0 {
        return x;
    }
    let t = x.trunc();
    let d = x - t;
    if d.abs() > 0.5 {
        t + d.signum()
    } else if d.abs() < 0.5 {
        t
    } else if (t * 0.5).trunc() * 2.0 == t {
        t
    } else {
        t + d.signum()
    }
}
fn near32(x: f32) -> f32 {
    if !x.is_finite() || x.abs() >= 8388608.0 {
        return x;
    }
    let t = x.trunc();
    let d = x - t;
    if d.abs() > 0.5 {
        t + d.signum()
    } else if d.abs() < 0.5 {
        t
    } else if (t * 0.5).trunc() * 2.0 == t {
        t
    } else {
        t + d.signum()
    }
}
fn to_int(x: f64, lo: f64, hi: f64) -> Result<f64, Trap> {
    if x.is_nan() {
        return trap("an invalid conversion to integer");
    }
    if !(x > lo && x < hi) {
        return trap("integer overflow");
    }
    Ok(x)
}
fn le4(b: &[u8]) -> u64 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64
}
fn le8(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

impl Instance {
    /// Make the module's memory, globals and tables, fill them from its segments, and run its
    /// start function. `max_pages`: the host's own cap on the memory; `stop`: set from another
    /// thread, it ends whatever the module is running (at the next loop turn or call).
    pub fn new(module: Arc<Module>, host: &mut dyn Host, max_pages: u32, stop: Arc<AtomicBool>) -> Result<Instance, String> {
        let m = &*module;
        let mut host_ids = Vec::new();
        let mut host_narrow = Vec::new();
        let mut missing = Vec::new();
        for i in &m.imports {
            let t = &m.types[i.ty as usize];
            if t.results.len() > 8 || t.params.len() > 64 {
                return Err(format!("{}.{} takes or gives too many values", i.module, i.name));
            }
            let mut narrow = 0u8;
            for (k, r) in t.results.iter().enumerate() {
                if matches!(r, Ty::I32 | Ty::F32) {
                    narrow |= 1 << k;
                }
            }
            host_narrow.push(narrow);
            match host.resolve(&i.module, &i.name, t) {
                Some(id) => host_ids.push(id),
                None => missing.push(format!("{}.{}", i.module, i.name)),
            }
        }
        if !missing.is_empty() {
            return Err(format!("it asks for what HOM3 does not give: {}", missing.join(", ")));
        }
        let (min, max) = m.memory.unwrap_or((0, Some(0)));
        let cap = max.unwrap_or(MAX_PAGES).min(MAX_PAGES).min(max_pages);
        if min > cap {
            return Err(format!("it needs {} MiB of memory, more than it may have ({} MiB)", (min as usize * PAGE) >> 20, (cap as usize * PAGE) >> 20));
        }
        let mut mem: Vec<u8> = Vec::new();
        if mem.try_reserve_exact(min as usize * PAGE).is_err() {
            return Err(format!("no room for its {} MiB of memory", (min as usize * PAGE) >> 20));
        }
        mem.resize(min as usize * PAGE, 0);
        let globals: Vec<u64> = m.globals.iter().map(|g| g.init).collect();
        let mut tables: Vec<Vec<u64>> = m.tables.iter().map(|(a, _)| vec![NULL; *a as usize]).collect();
        let table_max: Vec<u32> = m.tables.iter().map(|(_, b)| b.unwrap_or(MAX_TABLE).min(MAX_TABLE)).collect();
        let mut elem_gone = vec![false; m.elems.len()];
        for (i, e) in m.elems.iter().enumerate() {
            match e.mode {
                ElemMode::Active(t, o) => {
                    let t = &mut tables[t as usize];
                    let o = o as usize;
                    if o + e.funcs.len() > t.len() {
                        return Err("an element segment past the end of its table".to_string());
                    }
                    for (k, f) in e.funcs.iter().enumerate() {
                        t[o + k] = f.map(|f| f as u64).unwrap_or(NULL);
                    }
                    elem_gone[i] = true;
                }
                ElemMode::Declared => elem_gone[i] = true,
                ElemMode::Passive => {}
            }
        }
        let mut data_gone = vec![false; m.datas.len()];
        for (i, d) in m.datas.iter().enumerate() {
            if let Some(o) = d.active {
                let o = o as usize;
                let dst = mem.get_mut(o..o + d.bytes.len()).ok_or("a data segment past the end of the memory")?;
                dst.copy_from_slice(&d.bytes);
                data_gone[i] = true;
            }
        }
        let mut inst = Instance {
            module: module.clone(),
            mem,
            mem_max: cap as usize,
            globals,
            tables,
            table_max,
            elem_gone,
            data_gone,
            host_ids,
            host_narrow,
            stack: vec![0u64; STACK + FRAME],
            frames: Vec::new(),
            top: 0,
            stop,
        };
        if let Some(s) = m.start {
            inst.call_index(host, s, &[]).map_err(|t| format!("its start function stopped: {}", t.0))?;
        }
        Ok(inst)
    }

    /// More memory, in pages: how many there were, or -1 when it may not have that much.
    pub fn grow(&mut self, pages: u32) -> u32 {
        let old = self.mem.len() / PAGE;
        let want = old + pages as usize;
        if want > self.mem_max || self.mem.try_reserve_exact(pages as usize * PAGE).is_err() {
            return u32::MAX;
        }
        self.mem.resize(want * PAGE, 0);
        old as u32
    }

    pub fn call(&mut self, host: &mut dyn Host, name: &str, args: &[u64]) -> Result<Vec<u64>, Trap> {
        match self.module.export_func(name) {
            Some(f) => self.call_index(host, f, args),
            None => trap(&format!("it has no function {}", name)),
        }
    }

    pub fn call_index(&mut self, host: &mut dyn Host, f: u32, args: &[u64]) -> Result<Vec<u64>, Trap> {
        let module = self.module.clone();
        let m = &*module;
        let t = m.func_type(f).ok_or(Trap("no such function".to_string()))?;
        if args.len() != t.params.len() {
            return trap("the wrong number of values for the function");
        }
        // 32-bit values are kept zero above
        let args: Vec<u64> = args.iter().zip(t.params.iter()).map(|(v, ty)| if matches!(ty, Ty::I32 | Ty::F32) { *v as u32 as u64 } else { *v }).collect();
        let ni = m.imports.len() as u32;
        if f < ni {
            let mut res = [0u64; 8];
            let nr = t.results.len();
            let id = self.host_ids[f as usize];
            host.call(self, id, &args, &mut res[..nr])?;
            return Ok(res[..nr].to_vec());
        }
        let fi = &m.funcs[(f - ni) as usize];
        let (base, floor) = (self.top, self.frames.len());
        let top = base + fi.locals as usize;
        if top + fi.max as usize > STACK || floor >= DEPTH {
            return trap("call stack exhausted");
        }
        self.stack[base..base + args.len()].copy_from_slice(&args);
        self.stack[base + args.len()..top].fill(0);
        let r = self.exec(host, f - ni, base, floor);
        // (after a trap the calls it stopped are forgotten; the host may call again)
        self.frames.truncate(floor);
        self.top = base;
        r?;
        Ok(self.stack[base..base + t.results.len()].to_vec())
    }

    fn exec(&mut self, host: &mut dyn Host, entry: u32, base: usize, floor: usize) -> Result<(), Trap> {
        let module = self.module.clone();
        let m = &*module;
        let code = &m.code[..];
        let funcs = &m.funcs[..];
        let brs = &m.brs[..];
        let consts = &m.consts[..];
        let inds = &m.inds[..];
        let ni = m.imports.len() as u32;
        let stop = self.stop.clone();
        // (asked to stop before it began: it gets a thousand turns, not a million)
        let mut fuel = if stop.load(Ordering::Relaxed) { FUEL >> 10 } else { FUEL };
        let mut fp = base;
        let mut pc = funcs[entry as usize].pc as usize;
        // the frame as an array of FRAME slots: a slot's number (16 bits) is always inside it.
        // The stack has FRAME slots to spare past the last place a frame may start
        macro_rules! frame {
            () => {
                match <&mut [u64; FRAME]>::try_from(&mut self.stack[fp..fp + FRAME]) {
                    Ok(f) => f,
                    Err(_) => return trap("call stack exhausted"),
                }
            };
        }
        let mut fr: &mut [u64; FRAME] = frame!();
        let mut mem: &mut [u8] = &mut self.mem[..];
        macro_rules! fuel {
            () => {{
                fuel -= 1;
                if fuel == 0 {
                    fuel = FUEL;
                    if stop.load(Ordering::Relaxed) {
                        return trap("stopped");
                    }
                }
            }};
        }
        macro_rules! call {
            ($f:expr, $base:expr) => {{
                let f: u32 = $f;
                let base: usize = $base;
                if f < ni {
                    let t = &m.types[m.imports[f as usize].ty as usize];
                    let np = t.params.len();
                    let nr = t.results.len();
                    let mut res = [0u64; 8];
                    let mut args = [0u64; 64];
                    args[..np].copy_from_slice(&fr[base..base + np]);
                    // the host has the whole instance while it answers; what is above this
                    // call's values is free for a call back into the module
                    self.top = fp + base + np.max(nr);
                    let id = self.host_ids[f as usize];
                    let r = host.call(self, id, &args[..np], &mut res[..nr]);
                    fr = frame!();
                    mem = &mut self.mem[..];
                    r?;
                    let narrow = self.host_narrow[f as usize];
                    for k in 0..nr {
                        fr[base + k] = if narrow & (1 << k) != 0 { res[k] as u32 as u64 } else { res[k] };
                    }
                } else {
                    let fi = &funcs[(f - ni) as usize];
                    let nfp = fp + base;
                    if nfp + fi.locals as usize + fi.max as usize > STACK || self.frames.len() >= DEPTH {
                        return trap("call stack exhausted");
                    }
                    fr[base + fi.params as usize..base + fi.locals as usize].fill(0);
                    self.frames.push(Frame { pc: pc as u32, fp: fp as u32 });
                    fp = nfp;
                    fr = frame!();
                    pc = fi.pc as usize;
                    fuel!();
                }
            }};
        }
        macro_rules! go {
            ($t:expr) => {{
                let t: u32 = $t;
                if t & BACK != 0 {
                    fuel!();
                }
                pc = (t & !BACK) as usize;
            }};
        }
        macro_rules! br {
            ($i:expr) => {{
                let b: Br = brs[$i as usize];
                if b.keep > 0 {
                    fr.copy_within(b.src as usize..(b.src + b.keep) as usize, b.dst as usize);
                }
                go!(b.pc);
            }};
        }
        macro_rules! bin {
            ($i:ident, $get:expr, $f:expr) => {{
                let x = $get(fr[$i.a as usize]);
                let y = $get(fr[$i.b as u16 as usize]);
                fr[$i.d as usize] = $f(x, y);
            }};
        }
        macro_rules! imm {
            ($i:ident, $f:expr) => {{
                let x = fr[$i.a as usize];
                fr[$i.d as usize] = $f(x, $i.b);
            }};
        }
        macro_rules! un {
            ($i:ident, $f:expr) => {{
                fr[$i.d as usize] = $f(fr[$i.a as usize]);
            }};
        }
        macro_rules! jcmp {
            ($i:ident, $get:expr, $f:expr) => {{
                if $f($get(fr[$i.d as usize]), $get(fr[$i.a as usize])) {
                    go!($i.b);
                }
            }};
        }
        macro_rules! jimm {
            ($i:ident, $get:expr, $f:expr) => {{
                if $f($get(fr[$i.d as usize]), $get(($i.a as u32 | ($i.c as u32) << 16) as u64)) {
                    go!($i.b);
                }
            }};
        }
        macro_rules! load {
            ($i:ident, $n:expr, $conv:expr) => {{
                let a = (fr[$i.a as usize] as u32) as usize + $i.b as usize;
                match mem.get(a..a + $n) {
                    Some(x) => fr[$i.d as usize] = $conv(x),
                    None => return trap("out of bounds memory access"),
                }
            }};
        }
        macro_rules! loadx {
            ($i:ident, $n:expr, $conv:expr) => {{
                let a = (fr[$i.a as usize] as u32).wrapping_add((fr[$i.b as u16 as usize] as u32) << ($i.c & 31)) as usize;
                match mem.get(a..a + $n) {
                    Some(x) => fr[$i.d as usize] = $conv(x),
                    None => return trap("out of bounds memory access"),
                }
            }};
        }
        macro_rules! loadi {
            ($i:ident, $n:expr, $conv:expr) => {{
                let a = ((fr[$i.a as usize] as u32) << ($i.c & 31)).wrapping_add($i.b) as usize;
                match mem.get(a..a + $n) {
                    Some(x) => fr[$i.d as usize] = $conv(x),
                    None => return trap("out of bounds memory access"),
                }
            }};
        }
        macro_rules! store {
            ($i:ident, $n:expr, $bytes:expr) => {{
                let v = fr[$i.d as usize];
                let a = (fr[$i.a as usize] as u32) as usize + $i.b as usize;
                match mem.get_mut(a..a + $n) {
                    Some(x) => x.copy_from_slice(&$bytes(v)[..$n]),
                    None => return trap("out of bounds memory access"),
                }
            }};
        }
        let w32 = |v: u64| v as u32;
        let s32 = |v: u64| v as u32 as i32;
        let w64 = |v: u64| v;
        let s64 = |v: u64| v as i64;
        loop {
            let i = code[pc];
            pc += 1;
            match i.k {
                K::Copy => fr[i.d as usize] = fr[i.a as usize],
                K::Const32 => fr[i.d as usize] = i.b as u64,
                K::Const64 => fr[i.d as usize] = consts[i.b as usize],
                K::I32Load => load!(i, 4, le4),
                K::I32Store => store!(i, 4, |v: u64| (v as u32).to_le_bytes()),
                K::I32AddI => imm!(i, |x: u64, c: u32| (x as u32).wrapping_add(c) as u64),
                K::I32Add => bin!(i, w32, |x: u32, y: u32| x.wrapping_add(y) as u64),
                K::Jump => go!(i.b),
                K::JumpIf => {
                    if fr[i.d as usize] as u32 != 0 {
                        go!(i.b);
                    }
                }
                K::JumpUnless => {
                    if fr[i.d as usize] as u32 == 0 {
                        go!(i.b);
                    }
                }
                K::AddJump => {
                    let v = (fr[i.a as usize] as u32).wrapping_add(i.c as i16 as i32 as u32);
                    fr[i.d as usize] = v as u64;
                    if v != 0 {
                        go!(i.b);
                    }
                }
                K::JEq => jcmp!(i, w32, |x: u32, y: u32| x == y),
                K::JNe => jcmp!(i, w32, |x: u32, y: u32| x != y),
                K::JLtS => jcmp!(i, s32, |x: i32, y: i32| x < y),
                K::JLtU => jcmp!(i, w32, |x: u32, y: u32| x < y),
                K::JGtS => jcmp!(i, s32, |x: i32, y: i32| x > y),
                K::JGtU => jcmp!(i, w32, |x: u32, y: u32| x > y),
                K::JLeS => jcmp!(i, s32, |x: i32, y: i32| x <= y),
                K::JLeU => jcmp!(i, w32, |x: u32, y: u32| x <= y),
                K::JGeS => jcmp!(i, s32, |x: i32, y: i32| x >= y),
                K::JGeU => jcmp!(i, w32, |x: u32, y: u32| x >= y),
                K::JEqI => jimm!(i, w32, |x: u32, y: u32| x == y),
                K::JNeI => jimm!(i, w32, |x: u32, y: u32| x != y),
                K::JLtSI => jimm!(i, s32, |x: i32, y: i32| x < y),
                K::JLtUI => jimm!(i, w32, |x: u32, y: u32| x < y),
                K::JGtSI => jimm!(i, s32, |x: i32, y: i32| x > y),
                K::JGtUI => jimm!(i, w32, |x: u32, y: u32| x > y),
                K::JLeSI => jimm!(i, s32, |x: i32, y: i32| x <= y),
                K::JLeUI => jimm!(i, w32, |x: u32, y: u32| x <= y),
                K::JGeSI => jimm!(i, s32, |x: i32, y: i32| x >= y),
                K::JGeUI => jimm!(i, w32, |x: u32, y: u32| x >= y),
                K::Unreachable => return trap("unreachable executed"),
                K::Br => br!(i.b),
                K::BrIf => {
                    if fr[i.d as usize] as u32 != 0 {
                        br!(i.b);
                    }
                }
                K::BrTable => {
                    let x = (fr[i.d as usize] as u32).min(i.a as u32 | (i.c as u32) << 16);
                    br!(i.b + x);
                }
                K::Return => {
                    let n = i.b as usize;
                    let a = i.a as usize;
                    if a != 0 {
                        if n == 1 {
                            fr[0] = fr[i.a as usize];
                        } else if n > 1 {
                            fr.copy_within(a..a + n, 0);
                        }
                    }
                    if self.frames.len() == floor {
                        return Ok(());
                    }
                    match self.frames.pop() {
                        Some(f) => {
                            pc = f.pc as usize;
                            fp = f.fp as usize;
                            fr = frame!();
                        }
                        None => return Ok(()),
                    }
                }
                K::Call => call!(i.b + ni, i.a as usize),
                K::CallHost => call!(i.b, i.a as usize),
                K::CallIndirect => {
                    let x = fr[i.d as usize] as u32 as usize;
                    let (canon, t) = inds[i.b as usize];
                    let f = match self.tables[t as usize].get(x) {
                        Some(&v) if v != NULL => v as u32,
                        Some(_) => return trap("an indirect call through an empty slot"),
                        None => return trap("an indirect call outside its table"),
                    };
                    if m.canon[m.func_types[f as usize] as usize] != canon {
                        return trap("an indirect call of the wrong type");
                    }
                    call!(f, i.a as usize);
                }
                K::Select => {
                    if fr[i.a as usize] as u32 == 0 {
                        fr[i.d as usize] = fr[i.b as u16 as usize];
                    }
                }
                K::GlobalGet => fr[i.d as usize] = self.globals[i.b as usize],
                K::GlobalSet => self.globals[i.b as usize] = fr[i.a as usize],
                K::TableGet => {
                    let x = fr[i.d as usize] as u32 as usize;
                    match self.tables[i.b as usize].get(x) {
                        Some(v) => fr[i.d as usize] = *v,
                        None => return trap("out of bounds table access"),
                    }
                }
                K::TableSet => {
                    let x = fr[i.d as usize] as u32 as usize;
                    let v = fr[i.d as usize + 1];
                    match self.tables[i.b as usize].get_mut(x) {
                        Some(t) => *t = v,
                        None => return trap("out of bounds table access"),
                    }
                }
                K::TableSize => fr[i.d as usize] = self.tables[i.b as usize].len() as u64,
                K::TableGrow => {
                    let v = fr[i.d as usize];
                    let n = fr[i.d as usize + 1] as u32 as usize;
                    let tb = &mut self.tables[i.b as usize];
                    let old = tb.len();
                    if old + n > self.table_max[i.b as usize] as usize {
                        fr[i.d as usize] = u32::MAX as u64;
                    } else {
                        tb.resize(old + n, v);
                        fr[i.d as usize] = old as u64;
                    }
                }
                K::TableFill => {
                    let d = fr[i.d as usize] as u32 as usize;
                    let v = fr[i.d as usize + 1];
                    let n = fr[i.d as usize + 2] as u32 as usize;
                    match self.tables[i.b as usize].get_mut(d..d + n) {
                        Some(x) => x.fill(v),
                        None => return trap("out of bounds table access"),
                    }
                }
                K::TableCopy => {
                    let d = fr[i.d as usize] as u32 as usize;
                    let src = fr[i.d as usize + 1] as u32 as usize;
                    let n = fr[i.d as usize + 2] as u32 as usize;
                    if src + n > self.tables[i.b as usize].len() || d + n > self.tables[i.c as usize].len() {
                        return trap("out of bounds table access");
                    }
                    let part: Vec<u64> = self.tables[i.b as usize][src..src + n].to_vec();
                    self.tables[i.c as usize][d..d + n].copy_from_slice(&part);
                }
                K::TableInit => {
                    let d = fr[i.d as usize] as u32 as usize;
                    let src = fr[i.d as usize + 1] as u32 as usize;
                    let n = fr[i.d as usize + 2] as u32 as usize;
                    let seg: &[Option<u32>] = if self.elem_gone[i.b as usize] { &[] } else { &m.elems[i.b as usize].funcs };
                    if src + n > seg.len() || d + n > self.tables[i.c as usize].len() {
                        return trap("out of bounds table access");
                    }
                    for k in 0..n {
                        self.tables[i.c as usize][d + k] = seg[src + k].map(|f| f as u64).unwrap_or(NULL);
                    }
                }
                K::ElemDrop => self.elem_gone[i.b as usize] = true,
                K::RefIsNull => fr[i.d as usize] = (fr[i.a as usize] == NULL) as u64,
                K::I64Load => load!(i, 8, le8),
                K::I32LoadX => loadx!(i, 4, le4),
                K::I32Load8UX => loadx!(i, 1, |x: &[u8]| x[0] as u64),
                K::I32Load8SX => loadx!(i, 1, |x: &[u8]| x[0] as i8 as i32 as u32 as u64),
                K::I32Load16UX => loadx!(i, 2, |x: &[u8]| u16::from_le_bytes([x[0], x[1]]) as u64),
                K::I32Load16SX => loadx!(i, 2, |x: &[u8]| i16::from_le_bytes([x[0], x[1]]) as i32 as u32 as u64),
                K::I64LoadX => loadx!(i, 8, le8),
                K::I32LoadI => loadi!(i, 4, le4),
                K::I32Load8UI => loadi!(i, 1, |x: &[u8]| x[0] as u64),
                K::I32Load8SI => loadi!(i, 1, |x: &[u8]| x[0] as i8 as i32 as u32 as u64),
                K::I32Load16UI => loadi!(i, 2, |x: &[u8]| u16::from_le_bytes([x[0], x[1]]) as u64),
                K::I32Load16SI => loadi!(i, 2, |x: &[u8]| i16::from_le_bytes([x[0], x[1]]) as i32 as u32 as u64),
                K::I64LoadI => loadi!(i, 8, le8),
                K::I32Load8UXX => {
                    let a = (fr[i.a as usize] as u32).wrapping_add(fr[i.b as u16 as usize] as u32) as usize;
                    let Some(x) = mem.get(a) else { return trap("out of bounds memory access") };
                    let a = (fr[i.c as usize] as u32).wrapping_add(*x as u32) as usize;
                    let Some(x) = mem.get(a) else { return trap("out of bounds memory access") };
                    fr[i.d as usize] = *x as u64;
                }
                K::I32Load8S => load!(i, 1, |x: &[u8]| x[0] as i8 as i32 as u32 as u64),
                K::I32Load8U => load!(i, 1, |x: &[u8]| x[0] as u64),
                K::I32Load16S => load!(i, 2, |x: &[u8]| i16::from_le_bytes([x[0], x[1]]) as i32 as u32 as u64),
                K::I32Load16U => load!(i, 2, |x: &[u8]| u16::from_le_bytes([x[0], x[1]]) as u64),
                K::I64Load8S => load!(i, 1, |x: &[u8]| x[0] as i8 as i64 as u64),
                K::I64Load8U => load!(i, 1, |x: &[u8]| x[0] as u64),
                K::I64Load16S => load!(i, 2, |x: &[u8]| i16::from_le_bytes([x[0], x[1]]) as i64 as u64),
                K::I64Load16U => load!(i, 2, |x: &[u8]| u16::from_le_bytes([x[0], x[1]]) as u64),
                K::I64Load32S => load!(i, 4, |x: &[u8]| i32::from_le_bytes([x[0], x[1], x[2], x[3]]) as i64 as u64),
                K::I64Store => store!(i, 8, |v: u64| v.to_le_bytes()),
                K::I32Store8 => store!(i, 1, |v: u64| [v as u8]),
                K::I32Store16 => store!(i, 2, |v: u64| (v as u16).to_le_bytes()),
                K::I64Store32 => store!(i, 4, |v: u64| (v as u32).to_le_bytes()),
                K::MemorySize => fr[i.d as usize] = (mem.len() / PAGE) as u64,
                K::MemoryGrow => {
                    let d = fr[i.a as usize] as u32;
                    let old = self.grow(d);
                    fr = frame!();
                    mem = &mut self.mem[..];
                    fr[i.d as usize] = old as u64;
                }
                K::MemoryCopy => {
                    let d = fr[i.d as usize] as u32 as usize;
                    let src = fr[i.d as usize + 1] as u32 as usize;
                    let n = fr[i.d as usize + 2] as u32 as usize;
                    if src + n > mem.len() || d + n > mem.len() {
                        return trap("out of bounds memory access");
                    }
                    mem.copy_within(src..src + n, d);
                }
                K::MemoryFill => {
                    let d = fr[i.d as usize] as u32 as usize;
                    let v = fr[i.d as usize + 1] as u8;
                    let n = fr[i.d as usize + 2] as u32 as usize;
                    match mem.get_mut(d..d + n) {
                        Some(x) => x.fill(v),
                        None => return trap("out of bounds memory access"),
                    }
                }
                K::MemoryInit => {
                    let d = fr[i.d as usize] as u32 as usize;
                    let src = fr[i.d as usize + 1] as u32 as usize;
                    let n = fr[i.d as usize + 2] as u32 as usize;
                    let data: &[u8] = if self.data_gone[i.b as usize] { &[] } else { &m.datas[i.b as usize].bytes };
                    if src + n > data.len() || d + n > mem.len() {
                        return trap("out of bounds memory access");
                    }
                    mem[d..d + n].copy_from_slice(&data[src..src + n]);
                }
                K::DataDrop => self.data_gone[i.b as usize] = true,
                K::I32Eqz => un!(i, |v: u64| (v as u32 == 0) as u64),
                K::I32Eq => bin!(i, w32, |x: u32, y: u32| (x == y) as u64),
                K::I32Ne => bin!(i, w32, |x: u32, y: u32| (x != y) as u64),
                K::I32LtS => bin!(i, s32, |x: i32, y: i32| (x < y) as u64),
                K::I32LtU => bin!(i, w32, |x: u32, y: u32| (x < y) as u64),
                K::I32GtS => bin!(i, s32, |x: i32, y: i32| (x > y) as u64),
                K::I32GtU => bin!(i, w32, |x: u32, y: u32| (x > y) as u64),
                K::I32LeS => bin!(i, s32, |x: i32, y: i32| (x <= y) as u64),
                K::I32LeU => bin!(i, w32, |x: u32, y: u32| (x <= y) as u64),
                K::I32GeS => bin!(i, s32, |x: i32, y: i32| (x >= y) as u64),
                K::I32GeU => bin!(i, w32, |x: u32, y: u32| (x >= y) as u64),
                K::I64Eqz => un!(i, |v: u64| (v == 0) as u64),
                K::I64Eq => bin!(i, w64, |x: u64, y: u64| (x == y) as u64),
                K::I64Ne => bin!(i, w64, |x: u64, y: u64| (x != y) as u64),
                K::I64LtS => bin!(i, s64, |x: i64, y: i64| (x < y) as u64),
                K::I64LtU => bin!(i, w64, |x: u64, y: u64| (x < y) as u64),
                K::I64GtS => bin!(i, s64, |x: i64, y: i64| (x > y) as u64),
                K::I64GtU => bin!(i, w64, |x: u64, y: u64| (x > y) as u64),
                K::I64LeS => bin!(i, s64, |x: i64, y: i64| (x <= y) as u64),
                K::I64LeU => bin!(i, w64, |x: u64, y: u64| (x <= y) as u64),
                K::I64GeS => bin!(i, s64, |x: i64, y: i64| (x >= y) as u64),
                K::I64GeU => bin!(i, w64, |x: u64, y: u64| (x >= y) as u64),
                K::F32Eq => bin!(i, f32v, |x: f32, y: f32| (x == y) as u64),
                K::F32Ne => bin!(i, f32v, |x: f32, y: f32| (x != y) as u64),
                K::F32Lt => bin!(i, f32v, |x: f32, y: f32| (x < y) as u64),
                K::F32Gt => bin!(i, f32v, |x: f32, y: f32| (x > y) as u64),
                K::F32Le => bin!(i, f32v, |x: f32, y: f32| (x <= y) as u64),
                K::F32Ge => bin!(i, f32v, |x: f32, y: f32| (x >= y) as u64),
                K::F64Eq => bin!(i, f64v, |x: f64, y: f64| (x == y) as u64),
                K::F64Ne => bin!(i, f64v, |x: f64, y: f64| (x != y) as u64),
                K::F64Lt => bin!(i, f64v, |x: f64, y: f64| (x < y) as u64),
                K::F64Gt => bin!(i, f64v, |x: f64, y: f64| (x > y) as u64),
                K::F64Le => bin!(i, f64v, |x: f64, y: f64| (x <= y) as u64),
                K::F64Ge => bin!(i, f64v, |x: f64, y: f64| (x >= y) as u64),
                K::I32Clz => un!(i, |v: u64| (v as u32).leading_zeros() as u64),
                K::I32Ctz => un!(i, |v: u64| (v as u32).trailing_zeros() as u64),
                K::I32Popcnt => un!(i, |v: u64| (v as u32).count_ones() as u64),
                K::I32Sub => bin!(i, w32, |x: u32, y: u32| x.wrapping_sub(y) as u64),
                K::I32Mul => bin!(i, w32, |x: u32, y: u32| x.wrapping_mul(y) as u64),
                K::I32DivS => {
                    let y = fr[i.b as u16 as usize] as u32 as i32;
                    let x = fr[i.a as usize] as u32 as i32;
                    if y == 0 {
                        return trap("integer divide by zero");
                    }
                    if x == i32::MIN && y == -1 {
                        return trap("integer overflow");
                    }
                    fr[i.d as usize] = (x / y) as u32 as u64;
                }
                K::I32DivU => {
                    let y = fr[i.b as u16 as usize] as u32;
                    if y == 0 {
                        return trap("integer divide by zero");
                    }
                    fr[i.d as usize] = ((fr[i.a as usize] as u32) / y) as u64;
                }
                K::I32RemS => {
                    let y = fr[i.b as u16 as usize] as u32 as i32;
                    if y == 0 {
                        return trap("integer divide by zero");
                    }
                    fr[i.d as usize] = (fr[i.a as usize] as u32 as i32).wrapping_rem(y) as u32 as u64;
                }
                K::I32RemU => {
                    let y = fr[i.b as u16 as usize] as u32;
                    if y == 0 {
                        return trap("integer divide by zero");
                    }
                    fr[i.d as usize] = ((fr[i.a as usize] as u32) % y) as u64;
                }
                K::I32And => bin!(i, w32, |x: u32, y: u32| (x & y) as u64),
                K::I32Or => bin!(i, w32, |x: u32, y: u32| (x | y) as u64),
                K::I32Xor => bin!(i, w32, |x: u32, y: u32| (x ^ y) as u64),
                K::I32Shl => bin!(i, w32, |x: u32, y: u32| x.wrapping_shl(y) as u64),
                K::I32ShrS => bin!(i, w32, |x: u32, y: u32| (x as i32).wrapping_shr(y) as u32 as u64),
                K::I32ShrU => bin!(i, w32, |x: u32, y: u32| x.wrapping_shr(y) as u64),
                K::I32Rotl => bin!(i, w32, |x: u32, y: u32| x.rotate_left(y & 31) as u64),
                K::I32Rotr => bin!(i, w32, |x: u32, y: u32| x.rotate_right(y & 31) as u64),
                K::I64Clz => un!(i, |v: u64| v.leading_zeros() as u64),
                K::I64Ctz => un!(i, |v: u64| v.trailing_zeros() as u64),
                K::I64Popcnt => un!(i, |v: u64| v.count_ones() as u64),
                K::I64Add => bin!(i, w64, |x: u64, y: u64| x.wrapping_add(y)),
                K::I64Sub => bin!(i, w64, |x: u64, y: u64| x.wrapping_sub(y)),
                K::I64Mul => bin!(i, w64, |x: u64, y: u64| x.wrapping_mul(y)),
                K::I64DivS => {
                    let y = fr[i.b as u16 as usize] as i64;
                    let x = fr[i.a as usize] as i64;
                    if y == 0 {
                        return trap("integer divide by zero");
                    }
                    if x == i64::MIN && y == -1 {
                        return trap("integer overflow");
                    }
                    fr[i.d as usize] = (x / y) as u64;
                }
                K::I64DivU => {
                    let y = fr[i.b as u16 as usize];
                    if y == 0 {
                        return trap("integer divide by zero");
                    }
                    fr[i.d as usize] = fr[i.a as usize] / y;
                }
                K::I64RemS => {
                    let y = fr[i.b as u16 as usize] as i64;
                    if y == 0 {
                        return trap("integer divide by zero");
                    }
                    fr[i.d as usize] = (fr[i.a as usize] as i64).wrapping_rem(y) as u64;
                }
                K::I64RemU => {
                    let y = fr[i.b as u16 as usize];
                    if y == 0 {
                        return trap("integer divide by zero");
                    }
                    fr[i.d as usize] = fr[i.a as usize] % y;
                }
                K::I64And => bin!(i, w64, |x: u64, y: u64| x & y),
                K::I64Or => bin!(i, w64, |x: u64, y: u64| x | y),
                K::I64Xor => bin!(i, w64, |x: u64, y: u64| x ^ y),
                K::I64Shl => bin!(i, w64, |x: u64, y: u64| x.wrapping_shl(y as u32)),
                K::I64ShrS => bin!(i, w64, |x: u64, y: u64| (x as i64).wrapping_shr(y as u32) as u64),
                K::I64ShrU => bin!(i, w64, |x: u64, y: u64| x.wrapping_shr(y as u32)),
                K::I64Rotl => bin!(i, w64, |x: u64, y: u64| x.rotate_left((y & 63) as u32)),
                K::I64Rotr => bin!(i, w64, |x: u64, y: u64| x.rotate_right((y & 63) as u32)),
                K::F32Abs => un!(i, |v: u64| v & 0x7fff_ffff),
                K::F32Neg => un!(i, |v: u64| (v ^ 0x8000_0000) & 0xffff_ffff),
                K::F32Ceil => un!(i, |v: u64| b32(f32v(v).ceil())),
                K::F32Floor => un!(i, |v: u64| b32(f32v(v).floor())),
                K::F32Trunc => un!(i, |v: u64| b32(f32v(v).trunc())),
                K::F32Nearest => un!(i, |v: u64| b32(near32(f32v(v)))),
                K::F32Sqrt => un!(i, |v: u64| b32(f32v(v).sqrt())),
                K::F32Add => bin!(i, f32v, |x: f32, y: f32| b32(x + y)),
                K::F32Sub => bin!(i, f32v, |x: f32, y: f32| b32(x - y)),
                K::F32Mul => bin!(i, f32v, |x: f32, y: f32| b32(x * y)),
                K::F32Div => bin!(i, f32v, |x: f32, y: f32| b32(x / y)),
                K::F32Min => bin!(i, f32v, |x: f32, y: f32| b32(fmin32(x, y))),
                K::F32Max => bin!(i, f32v, |x: f32, y: f32| b32(fmax32(x, y))),
                K::F32Copysign => bin!(i, w64, |x: u64, y: u64| (x & 0x7fff_ffff) | (y & 0x8000_0000)),
                K::F64Abs => un!(i, |v: u64| v & 0x7fff_ffff_ffff_ffff),
                K::F64Neg => un!(i, |v: u64| v ^ 0x8000_0000_0000_0000),
                K::F64Ceil => un!(i, |v: u64| b64(f64v(v).ceil())),
                K::F64Floor => un!(i, |v: u64| b64(f64v(v).floor())),
                K::F64Trunc => un!(i, |v: u64| b64(f64v(v).trunc())),
                K::F64Nearest => un!(i, |v: u64| b64(near64(f64v(v)))),
                K::F64Sqrt => un!(i, |v: u64| b64(f64v(v).sqrt())),
                K::F64Add => bin!(i, f64v, |x: f64, y: f64| b64(x + y)),
                K::F64Sub => bin!(i, f64v, |x: f64, y: f64| b64(x - y)),
                K::F64Mul => bin!(i, f64v, |x: f64, y: f64| b64(x * y)),
                K::F64Div => bin!(i, f64v, |x: f64, y: f64| b64(x / y)),
                K::F64Min => bin!(i, f64v, |x: f64, y: f64| b64(fmin64(x, y))),
                K::F64Max => bin!(i, f64v, |x: f64, y: f64| b64(fmax64(x, y))),
                K::F64Copysign => bin!(i, w64, |x: u64, y: u64| (x & 0x7fff_ffff_ffff_ffff) | (y & 0x8000_0000_0000_0000)),
                K::I32WrapI64 => un!(i, |v: u64| v as u32 as u64),
                K::I32TruncF32S => fr[i.d as usize] = to_int(f32v(fr[i.a as usize]) as f64, -2147483649.0, 2147483648.0)? as i32 as u32 as u64,
                K::I32TruncF32U => fr[i.d as usize] = to_int(f32v(fr[i.a as usize]) as f64, -1.0, 4294967296.0)? as u32 as u64,
                K::I32TruncF64S => fr[i.d as usize] = to_int(f64v(fr[i.a as usize]), -2147483649.0, 2147483648.0)? as i32 as u32 as u64,
                K::I32TruncF64U => fr[i.d as usize] = to_int(f64v(fr[i.a as usize]), -1.0, 4294967296.0)? as u32 as u64,
                K::I64ExtendI32S => un!(i, |v: u64| v as u32 as i32 as i64 as u64),
                K::I64TruncF32S => fr[i.d as usize] = to_int(f32v(fr[i.a as usize]) as f64, -9223373136366403584.0, 9223372036854775808.0)? as i64 as u64,
                K::I64TruncF32U => fr[i.d as usize] = to_int(f32v(fr[i.a as usize]) as f64, -1.0, 18446744073709551616.0)? as u64,
                K::I64TruncF64S => fr[i.d as usize] = to_int(f64v(fr[i.a as usize]), -9223372036854777856.0, 9223372036854775808.0)? as i64 as u64,
                K::I64TruncF64U => fr[i.d as usize] = to_int(f64v(fr[i.a as usize]), -1.0, 18446744073709551616.0)? as u64,
                K::F32ConvertI32S => un!(i, |v: u64| b32(v as u32 as i32 as f32)),
                K::F32ConvertI32U => un!(i, |v: u64| b32(v as u32 as f32)),
                K::F32ConvertI64S => un!(i, |v: u64| b32(v as i64 as f32)),
                K::F32ConvertI64U => un!(i, |v: u64| b32(v as f32)),
                K::F32DemoteF64 => un!(i, |v: u64| b32(f64v(v) as f32)),
                K::F64ConvertI32S => un!(i, |v: u64| b64(v as u32 as i32 as f64)),
                K::F64ConvertI32U => un!(i, |v: u64| b64(v as u32 as f64)),
                K::F64ConvertI64S => un!(i, |v: u64| b64(v as i64 as f64)),
                K::F64ConvertI64U => un!(i, |v: u64| b64(v as f64)),
                K::F64PromoteF32 => un!(i, |v: u64| b64(f32v(v) as f64)),
                K::I32Extend8S => un!(i, |v: u64| v as u8 as i8 as i32 as u32 as u64),
                K::I32Extend16S => un!(i, |v: u64| v as u16 as i16 as i32 as u32 as u64),
                K::I64Extend8S => un!(i, |v: u64| v as u8 as i8 as i64 as u64),
                K::I64Extend16S => un!(i, |v: u64| v as u16 as i16 as i64 as u64),
                K::I64Extend32S => un!(i, |v: u64| v as u32 as i32 as i64 as u64),
                K::I32TruncSatF32S => un!(i, |v: u64| f32v(v) as i32 as u32 as u64),
                K::I32TruncSatF32U => un!(i, |v: u64| f32v(v) as u32 as u64),
                K::I32TruncSatF64S => un!(i, |v: u64| f64v(v) as i32 as u32 as u64),
                K::I32TruncSatF64U => un!(i, |v: u64| f64v(v) as u32 as u64),
                K::I64TruncSatF32S => un!(i, |v: u64| f32v(v) as i64 as u64),
                K::I64TruncSatF32U => un!(i, |v: u64| f32v(v) as u64),
                K::I64TruncSatF64S => un!(i, |v: u64| f64v(v) as i64 as u64),
                K::I64TruncSatF64U => un!(i, |v: u64| f64v(v) as u64),
                K::I32SubI => imm!(i, |x: u64, c: u32| (x as u32).wrapping_sub(c) as u64),
                K::I32MulI => imm!(i, |x: u64, c: u32| (x as u32).wrapping_mul(c) as u64),
                K::I32Bits => fr[i.d as usize] = (fr[i.a as usize] as u32 >> (i.c & 31) & i.b) as u64,
                K::I32AddShl => fr[i.d as usize] = (fr[i.a as usize] as u32).wrapping_add((fr[i.b as u16 as usize] as u32) << (i.c & 31)) as u64,
                K::F32AddI => imm!(i, |x: u64, c: u32| b32(f32v(x) + f32::from_bits(c))),
                K::F32SubI => imm!(i, |x: u64, c: u32| b32(f32v(x) - f32::from_bits(c))),
                K::F32MulI => imm!(i, |x: u64, c: u32| b32(f32v(x) * f32::from_bits(c))),
                K::F32DivI => imm!(i, |x: u64, c: u32| b32(f32v(x) / f32::from_bits(c))),
                K::F32MulAdd => {
                    let m = f32v(fr[i.a as usize]) * f32v(fr[i.b as u16 as usize]);
                    fr[i.d as usize] = b32(f32v(fr[i.c as usize]) + m);
                }
                K::I32AndI => imm!(i, |x: u64, c: u32| (x as u32 & c) as u64),
                K::I32OrI => imm!(i, |x: u64, c: u32| (x as u32 | c) as u64),
                K::I32XorI => imm!(i, |x: u64, c: u32| (x as u32 ^ c) as u64),
                K::I32ShlI => imm!(i, |x: u64, c: u32| (x as u32).wrapping_shl(c) as u64),
                K::I32ShrSI => imm!(i, |x: u64, c: u32| (x as u32 as i32).wrapping_shr(c) as u32 as u64),
                K::I32ShrUI => imm!(i, |x: u64, c: u32| (x as u32).wrapping_shr(c) as u64),
                K::I32EqI => imm!(i, |x: u64, c: u32| (x as u32 == c) as u64),
                K::I32NeI => imm!(i, |x: u64, c: u32| (x as u32 != c) as u64),
                K::I32LtSI => imm!(i, |x: u64, c: u32| ((x as u32 as i32) < (c as i32)) as u64),
                K::I32LtUI => imm!(i, |x: u64, c: u32| ((x as u32) < c) as u64),
                K::I32GtSI => imm!(i, |x: u64, c: u32| ((x as u32 as i32) > (c as i32)) as u64),
                K::I32GtUI => imm!(i, |x: u64, c: u32| ((x as u32) > c) as u64),
                K::I32LeSI => imm!(i, |x: u64, c: u32| ((x as u32 as i32) <= (c as i32)) as u64),
                K::I32LeUI => imm!(i, |x: u64, c: u32| ((x as u32) <= c) as u64),
                K::I32GeSI => imm!(i, |x: u64, c: u32| ((x as u32 as i32) >= (c as i32)) as u64),
                K::I32GeUI => imm!(i, |x: u64, c: u32| ((x as u32) >= c) as u64),
                K::I64AddI => imm!(i, |x: u64, c: u32| x.wrapping_add(c as i32 as i64 as u64)),
                K::I64AndI => imm!(i, |x: u64, c: u32| x & (c as i32 as i64 as u64)),
                K::I64ShlI => imm!(i, |x: u64, c: u32| x.wrapping_shl(c)),
                K::I64ShrSI => imm!(i, |x: u64, c: u32| (x as i64).wrapping_shr(c) as u64),
                K::I64ShrUI => imm!(i, |x: u64, c: u32| x.wrapping_shr(c)),
            }
        }
    }
}
