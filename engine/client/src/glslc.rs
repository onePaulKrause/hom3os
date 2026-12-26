//! A shader's tree checked: every name found, every value given its type and its place.
//!
//! Every variable of the shader (its globals, each function's parameters and locals) has its
//! own run of slots, one per number it holds: a vec3 three, a mat4 sixteen. No function calls
//! itself in this language, so a function's slots are fixed and its calls are run in place by
//! glslx.rs. What comes out is the same tree with names replaced by slots and every operator
//! and built-in function settled by the types it is used with.

use crate::glsl::{Declarator, Expr, Quals, Stmt, StructDef, Top, TypeName, EK};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum B {
    Bool,
    Int,
    UInt,
    Float,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ty {
    Void,
    S(B),
    V(B, u8),
    /// columns, rows
    M(u8, u8),
    Sampler,
    Struct(usize),
    Array(Box<Ty>, usize),
}

pub const TRUE: u32 = 0xFFFF_FFFF;

#[derive(Clone, Debug)]
pub struct StructInfo {
    pub name: String,
    pub fields: Vec<(String, Ty, u16)>,
    pub n: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Uop {
    Neg,
    Not,
    BitNot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bop {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Shl,
    Shr,
    BitAnd,
    BitOr,
    BitXor,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bi {
    Radians,
    Degrees,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Pow,
    Exp,
    Log,
    Exp2,
    Log2,
    Sqrt,
    InverseSqrt,
    Abs,
    Sign,
    Floor,
    Trunc,
    Round,
    RoundEven,
    Ceil,
    Fract,
    Mod,
    Modf,
    Min,
    Max,
    Clamp,
    Mix,
    Step,
    Smoothstep,
    IsNan,
    IsInf,
    FloatBitsToInt,
    IntBitsToFloat,
    Length,
    Distance,
    Dot,
    Cross,
    Normalize,
    FaceForward,
    Reflect,
    Refract,
    MatrixCompMult,
    OuterProduct,
    Transpose,
    Determinant,
    Inverse,
    LessThan,
    LessThanEqual,
    GreaterThan,
    GreaterThanEqual,
    Equal,
    NotEqual,
    Any,
    All,
    Not,
    Texture,
    TextureProj,
    TexelFetch,
    /// as Texture and TexelFetch, the place moved by a whole number of texels (the third value)
    TextureOffset,
    TexelFetchOffset,
    TextureSize,
    DFdx,
    DFdy,
    Fwidth,
}

#[derive(Clone, Debug)]
pub struct X {
    pub k: XK,
    pub ty: Ty,
}

#[derive(Clone, Debug)]
pub enum XK {
    K(Vec<u32>),
    Var(u32),
    Pick(Box<X>, Vec<u16>),
    Index(Box<X>, Box<X>),
    Ctor(Vec<X>),
    Un(Uop, Box<X>),
    Bin(Bop, Box<X>, Box<X>),
    LAnd(Box<X>, Box<X>),
    LOr(Box<X>, Box<X>),
    Cond(Box<X>, Box<X>, Box<X>),
    Assign(Box<Pl>, Box<X>),
    /// (the place, before the value is taken, up)
    IncDec(Box<Pl>, bool, bool),
    Call(u32, Vec<Arg>),
    Bi(Bi, Vec<X>),
    /// modf: the whole part goes to the place
    Modf(Box<X>, Box<Pl>),
    Comma(Box<X>, Box<X>),
}

#[derive(Clone, Debug)]
pub enum Arg {
    In(X),
    Out(Pl),
    InOut(Pl),
}

#[derive(Clone, Debug)]
pub struct Pl {
    pub k: PK,
    pub ty: Ty,
}

#[derive(Clone, Debug)]
pub enum PK {
    Var(u32),
    Pick(Box<Pl>, Vec<u16>),
    Index(Box<Pl>, Box<X>),
}

#[derive(Clone, Debug)]
pub enum S {
    Expr(X),
    Decl(u32, u16, Option<X>),
    If(X, Box<S>, Option<Box<S>>),
    Loop(Box<LoopS>),
    Return(Option<X>),
    Break(u32),
    Continue(u32),
    Discard,
    Block(Vec<S>),
    Switch(Box<SwitchS>),
    Nop,
}

#[derive(Clone, Debug)]
pub struct LoopS {
    pub init: Option<S>,
    pub cond: Option<X>,
    pub step: Option<X>,
    pub body: S,
    /// do .. while: the body runs once before the test
    pub post_test: bool,
    /// the step changes only what the loop itself declared
    pub free_step: bool,
    pub brk: u32,
    pub cont: u32,
}

#[derive(Clone, Debug)]
pub struct SwitchS {
    pub sel: X,
    pub cases: Vec<(Option<i32>, usize)>,
    pub body: Vec<S>,
    pub brk: u32,
    pub on: u32,
}

#[derive(Clone, Debug)]
pub struct ParamInfo {
    pub base: u32,
    pub ty: Ty,
    pub copy_in: bool,
    pub copy_out: bool,
}

#[derive(Clone, Debug)]
pub struct Func {
    pub name: String,
    pub params: Vec<ParamInfo>,
    pub ret: Ty,
    pub ret_base: u32,
    /// the slot that says a return was met
    pub flag: u32,
    pub lo: u32,
    pub hi: u32,
    pub body: Option<S>,
}

#[derive(Clone, Debug)]
pub struct VarDecl {
    pub name: String,
    pub ty: Ty,
    pub base: u32,
    pub location: Option<i32>,
    pub flat: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Builtins {
    pub position: Option<u32>,
    pub point_size: Option<u32>,
    pub vertex_id: Option<u32>,
    pub instance_id: Option<u32>,
    pub frag_coord: Option<u32>,
    pub point_coord: Option<u32>,
    pub front_facing: Option<u32>,
    pub frag_color: Option<u32>,
    pub frag_depth: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Shader {
    pub vertex: bool,
    pub version: u32,
    pub structs: Vec<StructInfo>,
    pub nslots: u32,
    pub funcs: Vec<Func>,
    pub main: usize,
    pub globals_init: Vec<S>,
    pub uniforms: Vec<VarDecl>,
    pub inputs: Vec<VarDecl>,
    pub outputs: Vec<VarDecl>,
    pub bi: Builtins,
    /// the slot that says the fragment was discarded
    pub dead: u32,
    pub derivs: bool,
}

impl Shader {
    pub fn scalars(&self, t: &Ty) -> usize {
        scalars(t, &self.structs)
    }
}

pub fn scalars(t: &Ty, structs: &[StructInfo]) -> usize {
    match t {
        Ty::Void => 0,
        Ty::S(_) | Ty::Sampler => 1,
        Ty::V(_, n) => *n as usize,
        Ty::M(c, r) => (*c as usize) * (*r as usize),
        Ty::Struct(i) => structs[*i].n as usize,
        Ty::Array(e, n) => scalars(e, structs) * n,
    }
}

/// The kind of number a type is made of (a matrix: float; a struct or array: none).
pub fn base_of(t: &Ty) -> Option<B> {
    match t {
        Ty::S(b) | Ty::V(b, _) => Some(*b),
        Ty::M(_, _) => Some(B::Float),
        Ty::Sampler => Some(B::Int),
        _ => None,
    }
}

fn basic_type(name: &str) -> Option<Ty> {
    Some(match name {
        "void" => Ty::Void,
        "float" => Ty::S(B::Float),
        "int" => Ty::S(B::Int),
        "uint" => Ty::S(B::UInt),
        "bool" => Ty::S(B::Bool),
        "vec2" => Ty::V(B::Float, 2),
        "vec3" => Ty::V(B::Float, 3),
        "vec4" => Ty::V(B::Float, 4),
        "ivec2" => Ty::V(B::Int, 2),
        "ivec3" => Ty::V(B::Int, 3),
        "ivec4" => Ty::V(B::Int, 4),
        "uvec2" => Ty::V(B::UInt, 2),
        "uvec3" => Ty::V(B::UInt, 3),
        "uvec4" => Ty::V(B::UInt, 4),
        "bvec2" => Ty::V(B::Bool, 2),
        "bvec3" => Ty::V(B::Bool, 3),
        "bvec4" => Ty::V(B::Bool, 4),
        "mat2" | "mat2x2" => Ty::M(2, 2),
        "mat3" | "mat3x3" => Ty::M(3, 3),
        "mat4" | "mat4x4" => Ty::M(4, 4),
        "mat2x3" => Ty::M(2, 3),
        "mat2x4" => Ty::M(2, 4),
        "mat3x2" => Ty::M(3, 2),
        "mat3x4" => Ty::M(3, 4),
        "mat4x2" => Ty::M(4, 2),
        "mat4x3" => Ty::M(4, 3),
        n if n.contains("sampler") => Ty::Sampler,
        _ => return None,
    })
}

fn type_text(t: &Ty) -> String {
    match t {
        Ty::Void => "void".into(),
        Ty::S(B::Float) => "float".into(),
        Ty::S(B::Int) => "int".into(),
        Ty::S(B::UInt) => "uint".into(),
        Ty::S(B::Bool) => "bool".into(),
        Ty::V(B::Float, n) => format!("vec{}", n),
        Ty::V(B::Int, n) => format!("ivec{}", n),
        Ty::V(B::UInt, n) => format!("uvec{}", n),
        Ty::V(B::Bool, n) => format!("bvec{}", n),
        Ty::M(c, r) => if c == r { format!("mat{}", c) } else { format!("mat{}x{}", c, r) },
        Ty::Sampler => "sampler".into(),
        Ty::Struct(_) => "struct".into(),
        Ty::Array(e, n) => format!("{}[{}]", type_text(e), n),
    }
}

#[derive(Clone)]
struct Sym {
    base: u32,
    ty: Ty,
    ro: bool,
    konst: Option<Vec<u32>>,
}

type R<T> = Result<T, String>;

struct Ck {
    sh: Shader,
    scopes: Vec<HashMap<String, Sym>>,
    by_name: HashMap<String, Vec<u32>>,
    next: u32,
    cur: Option<usize>,
    /// the loops (and switches) a statement is inside: (break's slot, continue's slot)
    loops: Vec<(u32, Option<u32>)>,
}

fn err<T>(line: u32, msg: impl Into<String>) -> R<T> {
    Err(format!("line {}: {}", line, msg.into()))
}

/// Check a shader's tree. The text of what is wrong, with its line, when it is not the language.
pub fn check(tops: &[Top], version: u32, vertex: bool) -> R<Shader> {
    let mut c = Ck {
        sh: Shader {
            vertex,
            version,
            structs: Vec::new(),
            nslots: 0,
            funcs: Vec::new(),
            main: usize::MAX,
            globals_init: Vec::new(),
            uniforms: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            bi: Builtins::default(),
            dead: 0,
            derivs: false,
        },
        scopes: vec![HashMap::new()],
        by_name: HashMap::new(),
        next: 0,
        cur: None,
        loops: Vec::new(),
    };
    c.sh.dead = c.alloc(1);
    for t in tops {
        match t {
            Top::Struct(sd) => c.struct_def(sd)?,
            Top::Global(q, tn, ds) => c.global(q, tn, ds)?,
            Top::Func { ret, name, params, body, line } => c.func(ret, name, params, body.as_deref(), *line)?,
        }
    }
    if c.sh.main == usize::MAX || c.sh.funcs[c.sh.main].body.is_none() {
        return Err("the shader has no main".into());
    }
    c.sh.nslots = c.next;
    Ok(c.sh)
}

impl Ck {
    fn alloc(&mut self, n: usize) -> u32 {
        let b = self.next;
        self.next += n as u32;
        b
    }

    fn n(&self, t: &Ty) -> usize {
        scalars(t, &self.sh.structs)
    }

    fn ty(&mut self, tn: &TypeName, line: u32) -> R<Ty> {
        let base = match basic_type(&tn.name) {
            Some(t) => t,
            None => match self.sh.structs.iter().position(|s| s.name == tn.name) {
                Some(i) => Ty::Struct(i),
                None => return err(line, format!("{} is not a type", tn.name)),
            },
        };
        self.arrayed(base, &tn.array, line, None)
    }

    /// A type with its array brackets (the length from the brackets, or from what fills it).
    fn arrayed(&mut self, base: Ty, array: &Option<Option<Box<Expr>>>, line: u32, filled: Option<usize>) -> R<Ty> {
        match array {
            None => Ok(base),
            Some(None) => match filled {
                Some(n) => Ok(Ty::Array(Box::new(base), n)),
                None => err(line, "an array needs its length"),
            },
            Some(Some(e)) => {
                let x = self.x(e)?;
                match self.fold(&x).and_then(|v| v.first().copied()) {
                    Some(n) if (n as i32) > 0 && (n as i32) <= 4096 => Ok(Ty::Array(Box::new(base), n as usize)),
                    _ => err(line, "an array's length must be a whole number known here"),
                }
            }
        }
    }

    fn struct_def(&mut self, sd: &StructDef) -> R<()> {
        let mut fields = Vec::new();
        let mut off = 0u16;
        for (tn, d) in sd.fields.iter() {
            let t = self.ty(tn, d.line)?;
            let t = self.arrayed(t, &d.array, d.line, None)?;
            let n = self.n(&t) as u16;
            fields.push((d.name.clone(), t, off));
            off += n;
        }
        self.sh.structs.push(StructInfo { name: sd.name.clone(), fields, n: off });
        Ok(())
    }

    fn declare(&mut self, name: &str, s: Sym) {
        if let Some(sc) = self.scopes.last_mut() {
            sc.insert(name.to_string(), s);
        }
    }

    fn lookup(&mut self, name: &str) -> Option<Sym> {
        for sc in self.scopes.iter().rev() {
            if let Some(s) = sc.get(name) {
                return Some(s.clone());
            }
        }
        // what the language itself provides
        let f4 = Ty::V(B::Float, 4);
        let (ty, ro, which): (Ty, bool, u8) = match (name, self.sh.vertex) {
            ("gl_Position", true) => (f4, false, 0),
            ("gl_PointSize", true) => (Ty::S(B::Float), false, 1),
            ("gl_VertexID", true) => (Ty::S(B::Int), true, 2),
            ("gl_InstanceID", true) => (Ty::S(B::Int), true, 3),
            ("gl_FragCoord", false) => (f4, true, 4),
            ("gl_PointCoord", false) => (Ty::V(B::Float, 2), true, 5),
            ("gl_FrontFacing", false) => (Ty::S(B::Bool), true, 6),
            ("gl_FragColor", false) => (f4, false, 7),
            ("gl_FragData", false) => (Ty::Array(Box::new(f4), 1), false, 7),
            ("gl_FragDepth", false) => (Ty::S(B::Float), false, 8),
            _ => return None,
        };
        let n = self.n(&ty);
        let cur = match which {
            0 => self.sh.bi.position,
            1 => self.sh.bi.point_size,
            2 => self.sh.bi.vertex_id,
            3 => self.sh.bi.instance_id,
            4 => self.sh.bi.frag_coord,
            5 => self.sh.bi.point_coord,
            6 => self.sh.bi.front_facing,
            7 => self.sh.bi.frag_color,
            _ => self.sh.bi.frag_depth,
        };
        let base = match cur {
            Some(b) => b,
            None => self.alloc(if which == 7 { 4 } else { n }),
        };
        let place = match which {
            0 => &mut self.sh.bi.position,
            1 => &mut self.sh.bi.point_size,
            2 => &mut self.sh.bi.vertex_id,
            3 => &mut self.sh.bi.instance_id,
            4 => &mut self.sh.bi.frag_coord,
            5 => &mut self.sh.bi.point_coord,
            6 => &mut self.sh.bi.front_facing,
            7 => &mut self.sh.bi.frag_color,
            _ => &mut self.sh.bi.frag_depth,
        };
        *place = Some(base);
        let s = Sym { base, ty, ro, konst: None };
        self.scopes[0].insert(name.to_string(), s.clone());
        Some(s)
    }

    fn global(&mut self, q: &Quals, tn: &TypeName, ds: &[Declarator]) -> R<()> {
        for d in ds {
            let base_t = self.ty(tn, d.line)?;
            let init = match &d.init {
                Some(e) => Some(self.x(e)?),
                None => None,
            };
            let filled = init.as_ref().and_then(|x| match &x.ty {
                Ty::Array(_, n) => Some(*n),
                _ => None,
            });
            let t = self.arrayed(base_t, &d.array, d.line, filled)?;
            let n = self.n(&t);
            let base = self.alloc(n);
            let decl = VarDecl { name: d.name.clone(), ty: t.clone(), base, location: q.location, flat: q.flat };
            let mut konst = None;
            if q.uniform {
                self.sh.uniforms.push(decl);
            } else if q.input {
                self.sh.inputs.push(decl);
            } else if q.output {
                self.sh.outputs.push(decl);
            } else if let Some(x) = init {
                let x = self.convert(x, &t, d.line)?;
                if q.konst {
                    konst = self.fold(&x);
                }
                self.sh.globals_init.push(S::Decl(base, n as u16, Some(x)));
            }
            self.declare(&d.name, Sym { base, ty: t, ro: q.uniform || q.konst || (q.input && !q.output), konst });
        }
        Ok(())
    }

    fn func(&mut self, ret: &TypeName, name: &str, params: &[crate::glsl::Param], body: Option<&[Stmt]>, line: u32) -> R<()> {
        let rty = self.ty(ret, line)?;
        let mut ptys = Vec::new();
        for p in params {
            let t = self.ty(&p.ty, line)?;
            ptys.push(self.arrayed(t, &p.array, line, None)?);
        }
        // the same name and parameter types as one already declared: that one is now defined
        let known = self.by_name.get(name).and_then(|v| v.iter().copied().find(|&i| {
            let f = &self.sh.funcs[i as usize];
            f.params.len() == ptys.len() && f.params.iter().zip(ptys.iter()).all(|(a, b)| a.ty == *b)
        }));
        let fi = match known {
            Some(i) => i as usize,
            None => {
                let i = self.sh.funcs.len();
                let params = ptys.iter().zip(params.iter()).map(|(t, p)| ParamInfo { base: 0, ty: t.clone(), copy_in: !p.quals.output, copy_out: p.quals.output || p.quals.inout }).collect();
                self.sh.funcs.push(Func { name: name.to_string(), params, ret: rty.clone(), ret_base: 0, flag: 0, lo: 0, hi: 0, body: None });
                self.by_name.entry(name.to_string()).or_default().push(i as u32);
                i
            }
        };
        let body = match body {
            Some(b) => b,
            None => return Ok(()),
        };
        if self.sh.funcs[fi].body.is_some() {
            return err(line, format!("{} is defined twice", name));
        }
        let lo = self.next;
        self.scopes.push(HashMap::new());
        for (k, p) in params.iter().enumerate() {
            let n = self.n(&ptys[k]);
            let base = self.alloc(n);
            self.sh.funcs[fi].params[k].base = base;
            if !p.name.is_empty() {
                self.declare(&p.name, Sym { base, ty: ptys[k].clone(), ro: p.quals.konst, konst: None });
            }
        }
        let rn = self.n(&rty);
        self.sh.funcs[fi].ret_base = self.alloc(rn);
        self.sh.funcs[fi].flag = self.alloc(1);
        self.sh.funcs[fi].lo = lo;
        self.cur = Some(fi);
        let mut stmts = Vec::new();
        for s in body {
            stmts.push(self.stmt(s)?);
        }
        self.cur = None;
        self.scopes.pop();
        self.sh.funcs[fi].hi = self.next;
        self.sh.funcs[fi].body = Some(S::Block(stmts));
        if name == "main" && params.is_empty() {
            self.sh.main = fi;
        }
        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> R<S> {
        Ok(match s {
            Stmt::Empty => S::Nop,
            Stmt::Expr(e) => S::Expr(self.x(e)?),
            Stmt::Block(v) => {
                self.scopes.push(HashMap::new());
                let mut out = Vec::new();
                for x in v {
                    out.push(self.stmt(x)?);
                }
                self.scopes.pop();
                S::Block(out)
            }
            Stmt::Decl(q, tn, ds) => {
                let mut out = Vec::new();
                for d in ds {
                    let base_t = self.ty(tn, d.line)?;
                    let init = match &d.init {
                        Some(e) => Some(self.x(e)?),
                        None => None,
                    };
                    let filled = init.as_ref().and_then(|x| match &x.ty {
                        Ty::Array(_, n) => Some(*n),
                        _ => None,
                    });
                    let t = self.arrayed(base_t, &d.array, d.line, filled)?;
                    let n = self.n(&t);
                    let base = self.alloc(n);
                    let mut konst = None;
                    let init = match init {
                        Some(x) => {
                            let x = self.convert(x, &t, d.line)?;
                            if q.konst {
                                konst = self.fold(&x);
                            }
                            Some(x)
                        }
                        None => None,
                    };
                    self.declare(&d.name, Sym { base, ty: t, ro: q.konst, konst });
                    out.push(S::Decl(base, n as u16, init));
                }
                match (out.len(), out.pop()) {
                    (1, Some(one)) => one,
                    (_, last) => {
                        out.extend(last);
                        S::Block(out)
                    }
                }
            }
            Stmt::If(c, a, b) => {
                let c = self.cond(c)?;
                let a = self.scoped(a)?;
                let b = match b {
                    Some(b) => Some(Box::new(self.scoped(b)?)),
                    None => None,
                };
                S::If(c, Box::new(a), b)
            }
            Stmt::For(init, cond, step, body) => {
                self.scopes.push(HashMap::new());
                let mark = self.next;
                let init = match init {
                    Some(i) => Some(self.stmt(i)?),
                    None => None,
                };
                let own = (mark, self.next);
                let cond = match cond {
                    Some(c) => Some(self.cond(c)?),
                    None => None,
                };
                let step = match step {
                    Some(e) => Some(self.x(e)?),
                    None => None,
                };
                let free_step = step.as_ref().map(|x| writes_within(x, own)).unwrap_or(true);
                let (brk, cont) = (self.alloc(1), self.alloc(1));
                self.loops.push((brk, Some(cont)));
                let body = self.scoped(body)?;
                self.loops.pop();
                self.scopes.pop();
                S::Loop(Box::new(LoopS { init, cond, step, body, post_test: false, free_step, brk, cont }))
            }
            Stmt::While(c, body) => {
                let cond = Some(self.cond(c)?);
                let (brk, cont) = (self.alloc(1), self.alloc(1));
                self.loops.push((brk, Some(cont)));
                let body = self.scoped(body)?;
                self.loops.pop();
                S::Loop(Box::new(LoopS { init: None, cond, step: None, body, post_test: false, free_step: true, brk, cont }))
            }
            Stmt::DoWhile(body, c) => {
                let (brk, cont) = (self.alloc(1), self.alloc(1));
                self.loops.push((brk, Some(cont)));
                let body = self.scoped(body)?;
                self.loops.pop();
                let cond = Some(self.cond(c)?);
                S::Loop(Box::new(LoopS { init: None, cond, step: None, body, post_test: true, free_step: true, brk, cont }))
            }
            Stmt::Return(e, line) => {
                let f = self.cur.ok_or("a return outside a function")?;
                let rty = self.sh.funcs[f].ret.clone();
                match e {
                    Some(e) => {
                        let x = self.x(e)?;
                        if rty == Ty::Void {
                            return err(*line, "a void function returns no value");
                        }
                        S::Return(Some(self.convert(x, &rty, *line)?))
                    }
                    None => S::Return(None),
                }
            }
            Stmt::Break(line) => match self.loops.last() {
                Some((b, _)) => S::Break(*b),
                None => return err(*line, "a break outside a loop"),
            },
            Stmt::Continue(line) => match self.loops.iter().rev().find_map(|l| l.1) {
                Some(c) => S::Continue(c),
                None => return err(*line, "a continue outside a loop"),
            },
            Stmt::Discard => S::Discard,
            Stmt::Switch(v, cases, body) => {
                let sel = self.x(v)?;
                if !matches!(sel.ty, Ty::S(B::Int) | Ty::S(B::UInt)) {
                    return err(v.line, "a switch needs a whole number");
                }
                let mut cs = Vec::new();
                for (label, at) in cases {
                    let l = match label {
                        Some(e) => {
                            let x = self.x(e)?;
                            match self.fold(&x).and_then(|v| v.first().copied()) {
                                Some(k) => Some(k as i32),
                                None => return err(e.line, "a case needs a whole number known here"),
                            }
                        }
                        None => None,
                    };
                    cs.push((l, *at));
                }
                let (brk, on) = (self.alloc(1), self.alloc(1));
                self.loops.push((brk, None));
                self.scopes.push(HashMap::new());
                let mut out = Vec::new();
                for x in body {
                    out.push(self.stmt(x)?);
                }
                self.scopes.pop();
                self.loops.pop();
                S::Switch(Box::new(SwitchS { sel, cases: cs, body: out, brk, on }))
            }
        })
    }

    fn scoped(&mut self, s: &Stmt) -> R<S> {
        self.scopes.push(HashMap::new());
        let r = self.stmt(s);
        self.scopes.pop();
        r
    }

    fn cond(&mut self, e: &Expr) -> R<X> {
        let x = self.x(e)?;
        if x.ty != Ty::S(B::Bool) {
            return err(e.line, format!("a condition must be a bool, this is {}", type_text(&x.ty)));
        }
        Ok(x)
    }

    /// A value known while checking (an array's length, a case's label): literals, const
    /// variables, and plain arithmetic on whole numbers.
    fn fold(&self, x: &X) -> Option<Vec<u32>> {
        match &x.k {
            XK::K(v) => Some(v.clone()),
            XK::Un(Uop::Neg, a) => {
                let v = self.fold(a)?;
                match base_of(&a.ty)? {
                    B::Float => Some(v.iter().map(|b| (-f32::from_bits(*b)).to_bits()).collect()),
                    _ => Some(v.iter().map(|b| (*b as i32).wrapping_neg() as u32).collect()),
                }
            }
            XK::Bin(op, a, b) if matches!(a.ty, Ty::S(B::Int) | Ty::S(B::UInt)) && a.ty == b.ty => {
                let (p, q) = (self.fold(a)?[0] as i32, self.fold(b)?[0] as i32);
                let r = match op {
                    Bop::Add => p.wrapping_add(q),
                    Bop::Sub => p.wrapping_sub(q),
                    Bop::Mul => p.wrapping_mul(q),
                    Bop::Div if q != 0 => p.wrapping_div(q),
                    Bop::Mod if q != 0 => p.wrapping_rem(q),
                    Bop::Shl => p.wrapping_shl(q as u32),
                    Bop::Shr => p.wrapping_shr(q as u32),
                    _ => return None,
                };
                Some(vec![r as u32])
            }
            XK::Ctor(args) if args.len() == 1 && matches!(x.ty, Ty::S(B::Int) | Ty::S(B::UInt)) => {
                let v = self.fold(&args[0])?;
                match base_of(&args[0].ty)? {
                    B::Float => Some(vec![f32::from_bits(v[0]) as i32 as u32]),
                    _ => Some(vec![v[0]]),
                }
            }
            _ => None,
        }
    }

    /// A value as the type wanted: itself when it is that type; a whole number made a float
    /// where a float is wanted (the language asks for 1.0, pages write 1).
    fn convert(&self, x: X, want: &Ty, line: u32) -> R<X> {
        if x.ty == *want {
            return Ok(x);
        }
        let ok = match (&x.ty, want) {
            (Ty::S(a), Ty::S(b)) => *a != B::Bool && *b != B::Bool,
            (Ty::V(a, n), Ty::V(b, m)) => n == m && *a != B::Bool && *b != B::Bool,
            (Ty::S(a), Ty::V(b, _)) => *a != B::Bool && *b == B::Float,
            _ => false,
        };
        if !ok {
            return err(line, format!("{} where {} is wanted", type_text(&x.ty), type_text(want)));
        }
        Ok(X { k: XK::Ctor(vec![x]), ty: want.clone() })
    }

    fn pick(&self, x: X, offs: Vec<u16>, ty: Ty) -> X {
        // a run of slots of a variable is itself a variable's slots
        if let XK::Var(base) = x.k {
            if offs.windows(2).all(|w| w[1] == w[0] + 1) && !offs.is_empty() {
                return X { k: XK::Var(base + offs[0] as u32), ty };
            }
            return X { k: XK::Pick(Box::new(X { k: XK::Var(base), ty: x.ty }), offs), ty };
        }
        if let XK::K(v) = &x.k {
            return X { k: XK::K(offs.iter().map(|o| v[*o as usize]).collect()), ty };
        }
        X { k: XK::Pick(Box::new(x), offs), ty }
    }

    fn pick_pl(&self, p: Pl, offs: Vec<u16>, ty: Ty) -> Pl {
        if let PK::Var(base) = p.k {
            if offs.windows(2).all(|w| w[1] == w[0] + 1) && !offs.is_empty() {
                return Pl { k: PK::Var(base + offs[0] as u32), ty };
            }
            return Pl { k: PK::Pick(Box::new(Pl { k: PK::Var(base), ty: p.ty }), offs), ty };
        }
        Pl { k: PK::Pick(Box::new(p), offs), ty }
    }

    /// What a field or an index of a type picks: (the offsets, the type picked).
    fn field_of(&self, t: &Ty, name: &str, line: u32) -> R<(Vec<u16>, Ty)> {
        match t {
            Ty::V(b, n) => {
                let mut offs = Vec::new();
                for ch in name.chars() {
                    let i = match ch {
                        'x' | 'r' | 's' => 0,
                        'y' | 'g' | 't' => 1,
                        'z' | 'b' | 'p' => 2,
                        'w' | 'a' | 'q' => 3,
                        _ => return err(line, format!(".{} is not a part of {}", name, type_text(t))),
                    };
                    if i >= *n as u16 {
                        return err(line, format!(".{} is not a part of {}", name, type_text(t)));
                    }
                    offs.push(i);
                }
                if offs.is_empty() || offs.len() > 4 {
                    return err(line, format!(".{} is not a part of {}", name, type_text(t)));
                }
                let ty = if offs.len() == 1 { Ty::S(*b) } else { Ty::V(*b, offs.len() as u8) };
                Ok((offs, ty))
            }
            Ty::Struct(i) => match self.sh.structs[*i].fields.iter().find(|f| f.0 == name) {
                Some((_, ft, off)) => {
                    let n = self.n(ft) as u16;
                    Ok(((*off..*off + n).collect(), ft.clone()))
                }
                None => err(line, format!("the struct has no field {}", name)),
            },
            _ => err(line, format!("{} has no field {}", type_text(t), name)),
        }
    }

    /// What indexing a type gives: (how many numbers each element holds, how many elements,
    /// the element's type).
    fn elem_of(&self, t: &Ty, line: u32) -> R<(usize, usize, Ty)> {
        match t {
            Ty::V(b, n) => Ok((1, *n as usize, Ty::S(*b))),
            Ty::M(c, r) => Ok((*r as usize, *c as usize, Ty::V(B::Float, *r))),
            Ty::Array(e, n) => Ok((self.n(e), *n, (**e).clone())),
            _ => err(line, format!("{} cannot be indexed", type_text(t))),
        }
    }

    fn place(&mut self, e: &Expr) -> R<Pl> {
        match &e.k {
            EK::Id(name) => match self.lookup(name) {
                Some(s) => {
                    if s.ro {
                        return err(e.line, format!("{} cannot be changed", name));
                    }
                    Ok(Pl { k: PK::Var(s.base), ty: s.ty })
                }
                None => err(e.line, format!("{} is not declared", name)),
            },
            EK::Field(b, name) => {
                let p = self.place(b)?;
                let (offs, ty) = self.field_of(&p.ty, name, e.line)?;
                Ok(self.pick_pl(p, offs, ty))
            }
            EK::Index(b, i) => {
                let p = self.place(b)?;
                let ix = self.x(i)?;
                if !matches!(ix.ty, Ty::S(B::Int) | Ty::S(B::UInt)) {
                    return err(e.line, "an index must be a whole number");
                }
                let (en, count, et) = self.elem_of(&p.ty, e.line)?;
                match self.fold(&ix).and_then(|v| v.first().copied()) {
                    Some(k) => {
                        if k as usize >= count {
                            return err(e.line, "an index past the end");
                        }
                        let o = (k as usize * en) as u16;
                        Ok(self.pick_pl(p, (o..o + en as u16).collect(), et))
                    }
                    None => Ok(Pl { k: PK::Index(Box::new(p), Box::new(ix)), ty: et }),
                }
            }
            _ => err(e.line, "this cannot be assigned to"),
        }
    }

    fn x(&mut self, e: &Expr) -> R<X> {
        let line = e.line;
        Ok(match &e.k {
            EK::Int(v, u) => X { k: XK::K(vec![*v as u32]), ty: Ty::S(if *u { B::UInt } else { B::Int }) },
            EK::Float(f) => X { k: XK::K(vec![f.to_bits()]), ty: Ty::S(B::Float) },
            EK::Bool(b) => X { k: XK::K(vec![if *b { TRUE } else { 0 }]), ty: Ty::S(B::Bool) },
            EK::Id(name) => match self.lookup(name) {
                Some(s) => match s.konst {
                    Some(v) if v.len() <= 16 => X { k: XK::K(v), ty: s.ty },
                    _ => X { k: XK::Var(s.base), ty: s.ty },
                },
                None => return err(line, format!("{} is not declared", name)),
            },
            EK::Comma(a, b) => {
                let (a, b) = (self.x(a)?, self.x(b)?);
                let ty = b.ty.clone();
                X { k: XK::Comma(Box::new(a), Box::new(b)), ty }
            }
            EK::Length(a) => {
                let a = self.x(a)?;
                let n = match &a.ty {
                    Ty::Array(_, n) => *n,
                    Ty::V(_, n) => *n as usize,
                    Ty::M(c, _) => *c as usize,
                    _ => return err(line, "length() of what has none"),
                };
                X { k: XK::K(vec![n as u32]), ty: Ty::S(B::Int) }
            }
            EK::Field(b, name) => {
                let v = self.x(b)?;
                let (offs, ty) = self.field_of(&v.ty, name, line)?;
                self.pick(v, offs, ty)
            }
            EK::Index(b, i) => {
                let v = self.x(b)?;
                let ix = self.x(i)?;
                if !matches!(ix.ty, Ty::S(B::Int) | Ty::S(B::UInt)) {
                    return err(line, "an index must be a whole number");
                }
                let (en, count, et) = self.elem_of(&v.ty, line)?;
                match self.fold(&ix).and_then(|k| k.first().copied()) {
                    Some(k) => {
                        if k as usize >= count {
                            return err(line, "an index past the end");
                        }
                        let o = (k as usize * en) as u16;
                        self.pick(v, (o..o + en as u16).collect(), et)
                    }
                    None => X { k: XK::Index(Box::new(v), Box::new(ix)), ty: et },
                }
            }
            EK::Un(op, a) => {
                let a = self.x(a)?;
                match *op {
                    "+" => a,
                    "-" => {
                        if !matches!(base_of(&a.ty), Some(B::Float) | Some(B::Int) | Some(B::UInt)) {
                            return err(line, "- of what is not a number");
                        }
                        let ty = a.ty.clone();
                        X { k: XK::Un(Uop::Neg, Box::new(a)), ty }
                    }
                    "!" => {
                        if a.ty != Ty::S(B::Bool) {
                            return err(line, "! needs a bool");
                        }
                        X { k: XK::Un(Uop::Not, Box::new(a)), ty: Ty::S(B::Bool) }
                    }
                    _ => {
                        if !matches!(base_of(&a.ty), Some(B::Int) | Some(B::UInt)) || matches!(a.ty, Ty::Sampler) {
                            return err(line, "~ needs a whole number");
                        }
                        let ty = a.ty.clone();
                        X { k: XK::Un(Uop::BitNot, Box::new(a)), ty }
                    }
                }
            }
            EK::IncDec(op, pre, a) => {
                let p = self.place(a)?;
                if !matches!(base_of(&p.ty), Some(B::Float) | Some(B::Int) | Some(B::UInt)) {
                    return err(line, "++ and -- need a number");
                }
                let ty = p.ty.clone();
                X { k: XK::IncDec(Box::new(p), *pre, *op == "++"), ty }
            }
            EK::Bin(op, a, b) => {
                let (a, b) = (self.x(a)?, self.x(b)?);
                self.bin(op, a, b, line)?
            }
            EK::Assign(op, l, r) => {
                let p = self.place(l)?;
                let rhs = self.x(r)?;
                let rhs = if *op == "=" {
                    rhs
                } else {
                    let cur = self.x(l)?;
                    self.bin(&op[..op.len() - 1], cur, rhs, line)?
                };
                let rhs = self.convert(rhs, &p.ty, line)?;
                let ty = p.ty.clone();
                X { k: XK::Assign(Box::new(p), Box::new(rhs)), ty }
            }
            EK::Cond(c, a, b) => {
                let c = self.cond(c)?;
                let (a, b) = (self.x(a)?, self.x(b)?);
                let (a, b) = self.same(a, b, line)?;
                let ty = a.ty.clone();
                X { k: XK::Cond(Box::new(c), Box::new(a), Box::new(b)), ty }
            }
            EK::Call(tn, args) => self.call(tn, args, line)?,
        })
    }

    /// Two values brought to one type (a whole number beside a float becomes a float).
    fn same(&self, a: X, b: X, line: u32) -> R<(X, X)> {
        if a.ty == b.ty {
            return Ok((a, b));
        }
        let fa = base_of(&a.ty) == Some(B::Float);
        if fa {
            let t = a.ty.clone();
            let b = self.convert(b, &t, line)?;
            Ok((a, b))
        } else {
            let t = b.ty.clone();
            let a = self.convert(a, &t, line)?;
            Ok((a, b))
        }
    }

    fn bin(&mut self, op: &str, a: X, b: X, line: u32) -> R<X> {
        let bad = |a: &X, b: &X| err::<X>(line, format!("{} {} {} is not the language", type_text(&a.ty), op, type_text(&b.ty)));
        let bop = match op {
            "+" => Bop::Add,
            "-" => Bop::Sub,
            "*" => Bop::Mul,
            "/" => Bop::Div,
            "%" => Bop::Mod,
            "<<" => Bop::Shl,
            ">>" => Bop::Shr,
            "&" => Bop::BitAnd,
            "|" => Bop::BitOr,
            "^" => Bop::BitXor,
            "<" => Bop::Lt,
            ">" => Bop::Gt,
            "<=" => Bop::Le,
            ">=" => Bop::Ge,
            "==" => Bop::Eq,
            "!=" => Bop::Ne,
            "&&" | "||" | "^^" => {
                if a.ty != Ty::S(B::Bool) || b.ty != Ty::S(B::Bool) {
                    return bad(&a, &b);
                }
                let k = match op {
                    "&&" => XK::LAnd(Box::new(a), Box::new(b)),
                    "||" => XK::LOr(Box::new(a), Box::new(b)),
                    _ => XK::Bin(Bop::Ne, Box::new(a), Box::new(b)),
                };
                return Ok(X { k, ty: Ty::S(B::Bool) });
            }
            _ => return err(line, format!("{} is not an operator here", op)),
        };
        // a whole number beside a float: the float's kind
        let (a, b) = match (base_of(&a.ty), base_of(&b.ty)) {
            (Some(B::Float), Some(B::Int)) | (Some(B::Float), Some(B::UInt)) if !matches!(bop, Bop::Shl | Bop::Shr) => {
                let t = match &b.ty {
                    Ty::V(_, n) => Ty::V(B::Float, *n),
                    _ => Ty::S(B::Float),
                };
                let b = self.convert(b, &t, line)?;
                (a, b)
            }
            (Some(B::Int), Some(B::Float)) | (Some(B::UInt), Some(B::Float)) if !matches!(bop, Bop::Shl | Bop::Shr) => {
                let t = match &a.ty {
                    Ty::V(_, n) => Ty::V(B::Float, *n),
                    _ => Ty::S(B::Float),
                };
                let a = self.convert(a, &t, line)?;
                (a, b)
            }
            (Some(B::Int), Some(B::UInt)) | (Some(B::UInt), Some(B::Int)) if !matches!(bop, Bop::Shl | Bop::Shr) => {
                let t = a.ty.clone();
                let b = match (&t, &b.ty) {
                    (Ty::S(_), Ty::S(_)) => self.convert(b, &t, line)?,
                    (Ty::V(_, n), Ty::V(_, m)) if n == m => self.convert(b, &t, line)?,
                    _ => b,
                };
                (a, b)
            }
            _ => (a, b),
        };
        let ty = match bop {
            Bop::Eq | Bop::Ne => {
                if a.ty != b.ty || a.ty == Ty::Void {
                    return bad(&a, &b);
                }
                Ty::S(B::Bool)
            }
            Bop::Lt | Bop::Gt | Bop::Le | Bop::Ge => match (&a.ty, &b.ty) {
                (Ty::S(x), Ty::S(y)) if x == y && *x != B::Bool => Ty::S(B::Bool),
                _ => return bad(&a, &b),
            },
            Bop::Shl | Bop::Shr => match (&a.ty, &b.ty) {
                (Ty::S(x), Ty::S(y)) if int(*x) && int(*y) => a.ty.clone(),
                (Ty::V(x, _), Ty::S(y)) if int(*x) && int(*y) => a.ty.clone(),
                (Ty::V(x, n), Ty::V(y, m)) if int(*x) && int(*y) && n == m => a.ty.clone(),
                _ => return bad(&a, &b),
            },
            Bop::Mod | Bop::BitAnd | Bop::BitOr | Bop::BitXor => match (&a.ty, &b.ty) {
                (Ty::S(x), Ty::S(y)) if int(*x) && x == y => a.ty.clone(),
                (Ty::V(x, _), Ty::S(y)) if int(*x) && x == y => a.ty.clone(),
                (Ty::S(x), Ty::V(y, _)) if int(*x) && x == y => b.ty.clone(),
                (Ty::V(x, n), Ty::V(y, m)) if int(*x) && x == y && n == m => a.ty.clone(),
                _ => return bad(&a, &b),
            },
            Bop::Add | Bop::Sub | Bop::Mul | Bop::Div => match (&a.ty, &b.ty) {
                (Ty::S(x), Ty::S(y)) if x == y && *x != B::Bool => a.ty.clone(),
                (Ty::V(x, _), Ty::S(y)) if x == y && *x != B::Bool => a.ty.clone(),
                (Ty::S(x), Ty::V(y, _)) if x == y && *x != B::Bool => b.ty.clone(),
                (Ty::V(x, n), Ty::V(y, m)) if x == y && n == m && *x != B::Bool => a.ty.clone(),
                (Ty::M(_, _), Ty::S(B::Float)) => a.ty.clone(),
                (Ty::S(B::Float), Ty::M(_, _)) => b.ty.clone(),
                (Ty::M(c1, r1), Ty::M(c2, r2)) => {
                    if bop == Bop::Mul {
                        if c1 != r2 {
                            return bad(&a, &b);
                        }
                        Ty::M(*c2, *r1)
                    } else {
                        if (c1, r1) != (c2, r2) {
                            return bad(&a, &b);
                        }
                        a.ty.clone()
                    }
                }
                (Ty::M(c, r), Ty::V(B::Float, n)) if bop == Bop::Mul && c == n => Ty::V(B::Float, *r),
                (Ty::V(B::Float, n), Ty::M(c, r)) if bop == Bop::Mul && r == n => Ty::V(B::Float, *c),
                _ => return bad(&a, &b),
            },
        };
        Ok(X { k: XK::Bin(bop, Box::new(a), Box::new(b)), ty })
    }

    fn call(&mut self, tn: &TypeName, args: &[Expr], line: u32) -> R<X> {
        // a value made from a type
        let made = match basic_type(&tn.name) {
            Some(t) => Some(t),
            None => self.sh.structs.iter().position(|s| s.name == tn.name).map(Ty::Struct),
        };
        if let Some(t) = made {
            let mut xs = Vec::new();
            for a in args {
                xs.push(self.x(a)?);
            }
            let t = self.arrayed(t, &tn.array, line, Some(xs.len()))?;
            return self.ctor(t, xs, line);
        }
        // modf hands its whole part out through its second argument
        if tn.name == "modf" && args.len() == 2 {
            let x = self.x(&args[0])?;
            let p = self.place(&args[1])?;
            if p.ty != x.ty || base_of(&x.ty) != Some(B::Float) {
                return err(line, "modf needs two floats of one type");
            }
            let ty = x.ty.clone();
            return Ok(X { k: XK::Modf(Box::new(x), Box::new(p)), ty });
        }
        // the page's own function: the one whose parameters these arguments are
        if let Some(cands) = self.by_name.get(&tn.name).cloned() {
            let mut xs: Vec<Option<X>> = Vec::new();
            for a in args {
                xs.push(Some(self.x(a)?));
            }
            let fits = |f: &Func, exact: bool| {
                f.params.len() == xs.len()
                    && f.params.iter().zip(xs.iter()).all(|(p, x)| {
                        let Some(x) = x.as_ref() else { return false };
                        let t = &x.ty;
                        *t == p.ty || (!exact && !p.copy_out && matches!((t, &p.ty), (Ty::S(B::Int), Ty::S(B::Float)) | (Ty::S(B::UInt), Ty::S(B::Float))))
                    })
            };
            let found = cands.iter().copied().find(|&i| fits(&self.sh.funcs[i as usize], true)).or_else(|| cands.iter().copied().find(|&i| fits(&self.sh.funcs[i as usize], false)));
            let fi = match found {
                Some(i) => i,
                None => return err(line, format!("no {} takes these arguments", tn.name)),
            };
            let (params, ret) = (self.sh.funcs[fi as usize].params.clone(), self.sh.funcs[fi as usize].ret.clone());
            let mut out = Vec::new();
            for (k, p) in params.iter().enumerate() {
                if p.copy_out {
                    let pl = self.place(&args[k])?;
                    out.push(if p.copy_in { Arg::InOut(pl) } else { Arg::Out(pl) });
                } else {
                    let x = match xs[k].take() {
                        Some(x) => x,
                        None => return err(line, format!("no {} takes these arguments", tn.name)),
                    };
                    out.push(Arg::In(self.convert(x, &p.ty, line)?));
                }
            }
            return Ok(X { k: XK::Call(fi, out), ty: ret });
        }
        let mut xs = Vec::new();
        for a in args {
            xs.push(self.x(a)?);
        }
        self.builtin(&tn.name, xs, line)
    }

    fn ctor(&mut self, t: Ty, xs: Vec<X>, line: u32) -> R<X> {
        let given: usize = xs.iter().map(|x| self.n(&x.ty)).sum();
        match &t {
            Ty::S(_) => {
                if xs.len() != 1 || given < 1 || base_of(&xs[0].ty).is_none() {
                    return err(line, format!("{} is made from one number", type_text(&t)));
                }
            }
            Ty::V(_, n) => {
                if xs.iter().any(|x| base_of(&x.ty).is_none()) {
                    return err(line, format!("{} is made from numbers", type_text(&t)));
                }
                let one = xs.len() == 1 && matches!(xs[0].ty, Ty::S(_));
                if !one && given < *n as usize {
                    return err(line, format!("{} needs {} numbers, {} given", type_text(&t), n, given));
                }
            }
            Ty::M(c, r) => {
                if xs.iter().any(|x| base_of(&x.ty).is_none()) {
                    return err(line, format!("{} is made from numbers", type_text(&t)));
                }
                let one = xs.len() == 1 && matches!(xs[0].ty, Ty::S(_) | Ty::M(_, _));
                if !one && given < (*c as usize) * (*r as usize) {
                    return err(line, format!("{} needs {} numbers, {} given", type_text(&t), c * r, given));
                }
            }
            Ty::Struct(i) => {
                let fields = self.sh.structs[*i].fields.clone();
                if fields.len() != xs.len() {
                    return err(line, "a struct is made from one value for each field");
                }
                let mut out = Vec::new();
                for (x, f) in xs.into_iter().zip(fields.iter()) {
                    out.push(self.convert(x, &f.1, line)?);
                }
                return Ok(X { k: XK::Ctor(out), ty: t });
            }
            Ty::Array(e, n) => {
                if xs.len() != *n {
                    return err(line, format!("the array needs {} values, {} given", n, xs.len()));
                }
                let mut out = Vec::new();
                for x in xs {
                    out.push(self.convert(x, e, line)?);
                }
                return Ok(X { k: XK::Ctor(out), ty: t });
            }
            _ => return err(line, format!("{} cannot be made this way", type_text(&t))),
        }
        Ok(X { k: XK::Ctor(xs), ty: t })
    }

    fn builtin(&mut self, name: &str, mut xs: Vec<X>, line: u32) -> R<X> {
        use Bi::*;
        let f = |n: u8| if n == 1 { Ty::S(B::Float) } else { Ty::V(B::Float, n) };
        let width = |t: &Ty| match t {
            Ty::S(_) => 1u8,
            Ty::V(_, n) => *n,
            _ => 0,
        };
        let bad = || err::<X>(line, format!("{} does not take these arguments", name));
        let bi = match name {
            "radians" => Radians,
            "degrees" => Degrees,
            "sin" => Sin,
            "cos" => Cos,
            "tan" => Tan,
            "asin" => Asin,
            "acos" => Acos,
            "atan" => if xs.len() == 2 { Atan2 } else { Atan },
            "sinh" => Sinh,
            "cosh" => Cosh,
            "tanh" => Tanh,
            "asinh" => Asinh,
            "acosh" => Acosh,
            "atanh" => Atanh,
            "pow" => Pow,
            "exp" => Exp,
            "log" => Log,
            "exp2" => Exp2,
            "log2" => Log2,
            "sqrt" => Sqrt,
            "inversesqrt" => InverseSqrt,
            "abs" => Abs,
            "sign" => Sign,
            "floor" => Floor,
            "trunc" => Trunc,
            "round" => Round,
            "roundEven" => RoundEven,
            "ceil" => Ceil,
            "fract" => Fract,
            "mod" => Mod,
            "min" => Min,
            "max" => Max,
            "clamp" => Clamp,
            "mix" => Mix,
            "step" => Step,
            "smoothstep" => Smoothstep,
            "isnan" => IsNan,
            "isinf" => IsInf,
            "floatBitsToInt" | "floatBitsToUint" => FloatBitsToInt,
            "intBitsToFloat" | "uintBitsToFloat" => IntBitsToFloat,
            "length" => Length,
            "distance" => Distance,
            "dot" => Dot,
            "cross" => Cross,
            "normalize" => Normalize,
            "faceforward" => FaceForward,
            "reflect" => Reflect,
            "refract" => Refract,
            "matrixCompMult" => MatrixCompMult,
            "outerProduct" => OuterProduct,
            "transpose" => Transpose,
            "determinant" => Determinant,
            "inverse" => Inverse,
            "lessThan" => LessThan,
            "lessThanEqual" => LessThanEqual,
            "greaterThan" => GreaterThan,
            "greaterThanEqual" => GreaterThanEqual,
            "equal" => Equal,
            "notEqual" => NotEqual,
            "any" => Any,
            "all" => All,
            "not" => Not,
            "texture" | "texture2D" | "textureCube" | "textureLod" | "texture2DLod" | "textureGrad" | "textureCubeLod" | "texture2DLodEXT" => Texture,
            "textureProj" | "texture2DProj" | "textureProjLod" | "texture2DProjLod" => TextureProj,
            "textureOffset" | "textureLodOffset" | "textureGradOffset" => TextureOffset,
            "texelFetch" => TexelFetch,
            "texelFetchOffset" => TexelFetchOffset,
            "textureSize" => TextureSize,
            "dFdx" => DFdx,
            "dFdy" => DFdy,
            "fwidth" => Fwidth,
            _ => return err(line, format!("{} is not declared", name)),
        };
        if xs.is_empty() {
            return bad();
        }
        // a whole number where the function wants a float
        let floaty = !matches!(bi, Abs | Sign | Min | Max | Clamp | FloatBitsToInt | IntBitsToFloat | LessThan | LessThanEqual | GreaterThan | GreaterThanEqual | Equal | NotEqual | Any | All | Not | Texture | TextureProj | TexelFetch | TextureOffset | TexelFetchOffset | TextureSize | Mix)
            || (matches!(bi, Min | Max | Clamp) && xs.iter().any(|x| base_of(&x.ty) == Some(B::Float)));
        if floaty {
            for i in 0..xs.len() {
                if matches!(base_of(&xs[i].ty), Some(B::Int) | Some(B::UInt)) && !matches!(xs[i].ty, Ty::Sampler) {
                    let t = f(width(&xs[i].ty).max(1));
                    let x = xs.remove(i);
                    xs.insert(i, self.convert(x, &t, line)?);
                }
            }
        }
        let t0 = xs[0].ty.clone();
        let isf = |t: &Ty| base_of(t) == Some(B::Float) && width(t) > 0;
        let num = |t: &Ty| matches!(base_of(t), Some(B::Float) | Some(B::Int) | Some(B::UInt)) && width(t) > 0;
        let ty = match bi {
            Radians | Degrees | Sin | Cos | Tan | Asin | Acos | Atan | Sinh | Cosh | Tanh | Asinh | Acosh | Atanh | Exp | Log | Exp2 | Log2 | Sqrt | InverseSqrt | Floor | Trunc | Round | RoundEven | Ceil | Fract | Normalize | DFdx | DFdy | Fwidth => {
                if xs.len() != 1 || !isf(&t0) {
                    return bad();
                }
                if matches!(bi, DFdx | DFdy | Fwidth) {
                    self.sh.derivs = true;
                }
                t0
            }
            Abs | Sign => {
                if xs.len() != 1 || !matches!(base_of(&t0), Some(B::Float) | Some(B::Int)) || width(&t0) == 0 {
                    return bad();
                }
                t0
            }
            Atan2 | Pow => {
                if xs.len() != 2 || !isf(&t0) || xs[1].ty != t0 {
                    return bad();
                }
                t0
            }
            Mod | Min | Max => {
                if xs.len() != 2 || !num(&t0) || (bi == Mod && !isf(&t0)) {
                    return bad();
                }
                if xs[1].ty != t0 {
                    // the second may be one number for all
                    let want = Ty::S(base_of(&t0).unwrap_or(B::Float));
                    if let Some(b) = xs.pop() {
                        xs.push(self.convert(b, &want, line)?);
                    }
                }
                t0
            }
            Clamp => {
                if xs.len() != 3 || !num(&t0) {
                    return bad();
                }
                let want = Ty::S(base_of(&t0).unwrap_or(B::Float));
                for i in [2, 1] {
                    if xs[i].ty != t0 {
                        let b = xs.remove(i);
                        xs.insert(i, self.convert(b, &want, line)?);
                    }
                }
                t0
            }
            Mix => {
                if xs.len() != 3 {
                    return bad();
                }
                for i in 0..2 {
                    if matches!(base_of(&xs[i].ty), Some(B::Int) | Some(B::UInt)) {
                        let t = f(width(&xs[i].ty).max(1));
                        let x = xs.remove(i);
                        xs.insert(i, self.convert(x, &t, line)?);
                    }
                }
                let t0 = xs[0].ty.clone();
                if !isf(&t0) || xs[1].ty != t0 {
                    return bad();
                }
                let sel = matches!(&xs[2].ty, Ty::S(B::Bool)) || matches!(&xs[2].ty, Ty::V(B::Bool, n) if *n == width(&t0));
                if !sel && xs[2].ty != t0 {
                    if let Some(b) = xs.pop() {
                        xs.push(self.convert(b, &Ty::S(B::Float), line)?);
                    }
                }
                t0
            }
            Step => {
                if xs.len() != 2 || !isf(&xs[1].ty) {
                    return bad();
                }
                if xs[0].ty != xs[1].ty && xs[0].ty != Ty::S(B::Float) {
                    return bad();
                }
                xs[1].ty.clone()
            }
            Smoothstep => {
                if xs.len() != 3 || !isf(&xs[2].ty) || xs[0].ty != xs[1].ty {
                    return bad();
                }
                if xs[0].ty != xs[2].ty && xs[0].ty != Ty::S(B::Float) {
                    return bad();
                }
                xs[2].ty.clone()
            }
            IsNan | IsInf => {
                if xs.len() != 1 || !isf(&t0) {
                    return bad();
                }
                match t0 {
                    Ty::V(_, n) => Ty::V(B::Bool, n),
                    _ => Ty::S(B::Bool),
                }
            }
            FloatBitsToInt => {
                if xs.len() != 1 || !isf(&t0) {
                    return bad();
                }
                let b = if name.ends_with("Uint") { B::UInt } else { B::Int };
                match t0 {
                    Ty::V(_, n) => Ty::V(b, n),
                    _ => Ty::S(b),
                }
            }
            IntBitsToFloat => {
                if xs.len() != 1 || !matches!(base_of(&t0), Some(B::Int) | Some(B::UInt)) {
                    return bad();
                }
                f(width(&t0))
            }
            Length => {
                if xs.len() != 1 || !isf(&t0) {
                    return bad();
                }
                Ty::S(B::Float)
            }
            Distance | Dot => {
                if xs.len() != 2 || !isf(&t0) || xs[1].ty != t0 {
                    return bad();
                }
                Ty::S(B::Float)
            }
            Cross => {
                if xs.len() != 2 || t0 != Ty::V(B::Float, 3) || xs[1].ty != t0 {
                    return bad();
                }
                t0
            }
            Reflect => {
                if xs.len() != 2 || !isf(&t0) || xs[1].ty != t0 {
                    return bad();
                }
                t0
            }
            FaceForward => {
                if xs.len() != 3 || !isf(&t0) || xs[1].ty != t0 || xs[2].ty != t0 {
                    return bad();
                }
                t0
            }
            Refract => {
                if xs.len() != 3 || !isf(&t0) || xs[1].ty != t0 || xs[2].ty != Ty::S(B::Float) {
                    return bad();
                }
                t0
            }
            MatrixCompMult => {
                if xs.len() != 2 || !matches!(t0, Ty::M(_, _)) || xs[1].ty != t0 {
                    return bad();
                }
                t0
            }
            OuterProduct => match (&xs[0].ty, xs.get(1).map(|x| &x.ty)) {
                (Ty::V(B::Float, r), Some(Ty::V(B::Float, c))) if xs.len() == 2 => Ty::M(*c, *r),
                _ => return bad(),
            },
            Transpose => match &t0 {
                Ty::M(c, r) if xs.len() == 1 => Ty::M(*r, *c),
                _ => return bad(),
            },
            Determinant => match &t0 {
                Ty::M(c, r) if xs.len() == 1 && c == r => Ty::S(B::Float),
                _ => return bad(),
            },
            Inverse => match &t0 {
                Ty::M(c, r) if xs.len() == 1 && c == r => t0.clone(),
                _ => return bad(),
            },
            LessThan | LessThanEqual | GreaterThan | GreaterThanEqual | Equal | NotEqual => match (&xs[0].ty, xs.get(1).map(|x| &x.ty)) {
                (Ty::V(a, n), Some(Ty::V(b, m))) if xs.len() == 2 && a == b && n == m && (*a != B::Bool || matches!(bi, Equal | NotEqual)) => Ty::V(B::Bool, *n),
                _ => return bad(),
            },
            Any | All => match &t0 {
                Ty::V(B::Bool, _) if xs.len() == 1 => Ty::S(B::Bool),
                _ => return bad(),
            },
            Not => match &t0 {
                Ty::V(B::Bool, _) if xs.len() == 1 => t0.clone(),
                _ => return bad(),
            },
            Texture | TextureProj => {
                if xs.len() < 2 || t0 != Ty::Sampler || !isf(&xs[1].ty) {
                    return bad();
                }
                xs.truncate(2);
                Ty::V(B::Float, 4)
            }
            TexelFetch => {
                if xs.len() < 2 || t0 != Ty::Sampler || !matches!(xs[1].ty, Ty::V(B::Int, _)) {
                    return bad();
                }
                xs.truncate(2);
                Ty::V(B::Float, 4)
            }
            TextureOffset | TexelFetchOffset => {
                // (sampler, place, offset[, bias]); with a level or slopes named first:
                // (sampler, place, level, offset), (sampler, place, dx, dy, offset)
                let at = match name {
                    "textureOffset" => 2,
                    "textureGradOffset" => 4,
                    _ => 3,
                };
                let place_ok = if bi == TexelFetchOffset { matches!(xs[1].ty, Ty::V(B::Int, _)) } else { isf(&xs[1].ty) };
                if xs.len() <= at || t0 != Ty::Sampler || !place_ok || !matches!(xs[at].ty, Ty::V(B::Int, 2)) {
                    return bad();
                }
                let off = xs.remove(at);
                xs.truncate(2);
                xs.push(off);
                Ty::V(B::Float, 4)
            }
            TextureSize => {
                if t0 != Ty::Sampler {
                    return bad();
                }
                xs.truncate(1);
                Ty::V(B::Int, 2)
            }
            Modf => return bad(),
        };
        Ok(X { k: XK::Bi(bi, xs), ty })
    }
}

fn int(b: B) -> bool {
    matches!(b, B::Int | B::UInt)
}

/// Whether everything a value changes lies in the slots lo..hi (a loop's step that only moves
/// the loop's own counter).
fn writes_within(x: &X, own: (u32, u32)) -> bool {
    fn base(p: &Pl) -> Option<u32> {
        match &p.k {
            PK::Var(b) => Some(*b),
            PK::Pick(q, _) => base(q),
            PK::Index(q, _) => base(q),
        }
    }
    let inside = |p: &Pl| base(p).map(|b| b >= own.0 && b < own.1).unwrap_or(false);
    match &x.k {
        XK::K(_) | XK::Var(_) => true,
        XK::Pick(a, _) | XK::Un(_, a) => writes_within(a, own),
        XK::Index(a, b) | XK::Bin(_, a, b) | XK::LAnd(a, b) | XK::LOr(a, b) | XK::Comma(a, b) => writes_within(a, own) && writes_within(b, own),
        XK::Ctor(v) | XK::Bi(_, v) => v.iter().all(|a| writes_within(a, own)),
        XK::Cond(a, b, c) => writes_within(a, own) && writes_within(b, own) && writes_within(c, own),
        XK::Assign(p, v) => inside(p) && writes_within(v, own),
        XK::IncDec(p, _, _) => inside(p),
        XK::Call(_, _) | XK::Modf(_, _) => false,
    }
}

/// Whether working a value out can change anything (an assignment, ++, a call of the page's
/// own function): such a value is worked out only where the language says it is.
pub fn has_effects(x: &X) -> bool {
    match &x.k {
        XK::K(_) | XK::Var(_) => false,
        XK::Pick(a, _) | XK::Un(_, a) => has_effects(a),
        XK::Index(a, b) | XK::Bin(_, a, b) | XK::LAnd(a, b) | XK::LOr(a, b) | XK::Comma(a, b) => has_effects(a) || has_effects(b),
        XK::Ctor(v) | XK::Bi(_, v) => v.iter().any(has_effects),
        XK::Cond(a, b, c) => has_effects(a) || has_effects(b) || has_effects(c),
        XK::Assign(_, _) | XK::IncDec(_, _, _) | XK::Call(_, _) | XK::Modf(_, _) => true,
    }
}
