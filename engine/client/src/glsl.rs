//! The shading language of a page's 3D canvas (GLSL ES 3.00 and 1.00): its text read into a
//! tree. glslc.rs checks the tree and names every value's place; glslx.rs runs it.
//!
//! What is read: the preprocessor (#version, #define with and without parameters, #undef,
//! #if / #ifdef / #ifndef / #elif / #else / #endif, #extension, #pragma, #line, #error),
//! declarations (with their qualifiers and layout), structs, arrays, functions and every
//! statement and operator of the language.

use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Id(String),
    Int(i64, bool),
    Float(f32),
    P(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub t: Tok,
    pub line: u32,
    /// the first token on its line
    pub bol: bool,
    /// a space stood before it
    pub sp: bool,
}

const PUNCT: &[&str] = &[
    "<<=", ">>=", "++", "--", "<=", ">=", "==", "!=", "&&", "||", "^^", "<<", ">>", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "(", ")", "{", "}", "[", "]", ".", ",", ";", ":", "?", "+", "-",
    "*", "/", "%", "<", ">", "=", "!", "&", "|", "^", "~", "#",
];

/// The text as tokens (comments and line splices gone).
pub fn lex(src: &str) -> Result<Vec<Token>, String> {
    let b: Vec<char> = src.chars().collect();
    let n = b.len();
    let mut out = Vec::new();
    let (mut i, mut line, mut bol, mut sp) = (0usize, 1u32, true, false);
    while i < n {
        let c = b[i];
        if c == '\n' {
            line += 1;
            bol = true;
            sp = false;
            i += 1;
            continue;
        }
        if c == '\\' && i + 1 < n && (b[i + 1] == '\n' || (b[i + 1] == '\r' && i + 2 < n && b[i + 2] == '\n')) {
            i += if b[i + 1] == '\n' { 2 } else { 3 };
            line += 1;
            continue;
        }
        if c.is_whitespace() {
            sp = true;
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < n && b[i + 1] == '/' {
            while i < n && b[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < n && b[i + 1] == '*' {
            i += 2;
            while i + 1 < n && !(b[i] == '*' && b[i + 1] == '/') {
                if b[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            i = (i + 2).min(n);
            sp = true;
            continue;
        }
        let t = if c.is_ascii_alphabetic() || c == '_' {
            let s = i;
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == '_') {
                i += 1;
            }
            Tok::Id(b[s..i].iter().collect())
        } else if c.is_ascii_digit() || (c == '.' && i + 1 < n && b[i + 1].is_ascii_digit()) {
            let s = i;
            if c == '0' && i + 1 < n && (b[i + 1] == 'x' || b[i + 1] == 'X') {
                i += 2;
                let h = i;
                while i < n && b[i].is_ascii_hexdigit() {
                    i += 1;
                }
                let v = i64::from_str_radix(&b[h..i].iter().collect::<String>(), 16).map_err(|_| format!("line {}: a bad number", line))?;
                let u = i < n && (b[i] == 'u' || b[i] == 'U');
                if u {
                    i += 1;
                }
                Tok::Int(v, u)
            } else {
                let mut float = false;
                while i < n && b[i].is_ascii_digit() {
                    i += 1;
                }
                if i < n && b[i] == '.' {
                    float = true;
                    i += 1;
                    while i < n && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < n && (b[i] == 'e' || b[i] == 'E') {
                    let mut j = i + 1;
                    if j < n && (b[j] == '+' || b[j] == '-') {
                        j += 1;
                    }
                    if j < n && b[j].is_ascii_digit() {
                        float = true;
                        i = j;
                        while i < n && b[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
                let text: String = b[s..i].iter().collect();
                if float {
                    if i < n && (b[i] == 'f' || b[i] == 'F') {
                        i += 1;
                    }
                    Tok::Float(text.parse::<f32>().map_err(|_| format!("line {}: a bad number {}", line, text))?)
                } else {
                    let u = i < n && (b[i] == 'u' || b[i] == 'U');
                    if u {
                        i += 1;
                    }
                    let v = if text.len() > 1 && text.starts_with('0') { i64::from_str_radix(&text[1..], 8) } else { text.parse::<i64>() };
                    Tok::Int(v.map_err(|_| format!("line {}: a bad number {}", line, text))?, u)
                }
            }
        } else {
            let mut got = None;
            for p in PUNCT {
                let pc: Vec<char> = p.chars().collect();
                if i + pc.len() <= n && b[i..i + pc.len()] == pc[..] {
                    got = Some(*p);
                    break;
                }
            }
            match got {
                Some(p) => {
                    i += p.len();
                    Tok::P(p)
                }
                None => return Err(format!("line {}: a character the language does not have: {:?}", line, c)),
            }
        };
        out.push(Token { t, line, bol, sp });
        bol = false;
        sp = false;
    }
    out.push(Token { t: Tok::Eof, line, bol: true, sp: false });
    Ok(out)
}

struct Macro {
    params: Option<Vec<String>>,
    body: Vec<Token>,
}

/// The preprocessor: directives obeyed, macros put in. Returns the tokens and the version
/// (300 for "#version 300 es", else 100).
pub fn preprocess(toks: Vec<Token>) -> Result<(Vec<Token>, u32), String> {
    let mut defs: HashMap<String, Macro> = HashMap::new();
    let one = |v: i64| vec![Token { t: Tok::Int(v, false), line: 0, bol: false, sp: true }];
    defs.insert("GL_ES".into(), Macro { params: None, body: one(1) });
    defs.insert("GL_FRAGMENT_PRECISION_HIGH".into(), Macro { params: None, body: one(1) });
    // (a shader that names no version is in the first one)
    defs.insert("__VERSION__".into(), Macro { params: None, body: one(100) });
    let mut version = 100u32;
    let mut out: Vec<Token> = Vec::new();
    // each open #if: (this arm is read, an arm of it was already read, its parent is read)
    let mut conds: Vec<(bool, bool, bool)> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let live = conds.last().map(|c| c.0).unwrap_or(true);
        if toks[i].t == Tok::P("#") && toks[i].bol {
            // the directive's own tokens: to the end of its line
            let mut j = i + 1;
            while j < toks.len() && !toks[j].bol {
                j += 1;
            }
            let d = &toks[i + 1..j];
            let line = toks[i].line;
            let name = match d.first().map(|t| &t.t) {
                Some(Tok::Id(s)) => s.as_str(),
                _ => "",
            };
            match name {
                "version" => {
                    if let Some(Tok::Int(v, _)) = d.get(1).map(|t| &t.t) {
                        version = *v as u32;
                    }
                    defs.insert("__VERSION__".into(), Macro { params: None, body: one(version as i64) });
                }
                "define" if live => {
                    let mname = match d.get(1).map(|t| &t.t) {
                        Some(Tok::Id(s)) => s.clone(),
                        _ => return Err(format!("line {}: #define needs a name", line)),
                    };
                    let mut k = 2;
                    let mut params = None;
                    if d.get(2).map(|t| t.t == Tok::P("(") && !t.sp).unwrap_or(false) {
                        let mut ps = Vec::new();
                        k = 3;
                        while k < d.len() && d[k].t != Tok::P(")") {
                            if let Tok::Id(s) = &d[k].t {
                                ps.push(s.clone());
                            }
                            k += 1;
                        }
                        k += 1;
                        params = Some(ps);
                    }
                    defs.insert(mname, Macro { params, body: d[k.min(d.len())..].to_vec() });
                }
                "undef" if live => {
                    if let Some(Tok::Id(s)) = d.get(1).map(|t| &t.t) {
                        defs.remove(s);
                    }
                }
                "ifdef" | "ifndef" => {
                    let known = match d.get(1).map(|t| &t.t) {
                        Some(Tok::Id(s)) => defs.contains_key(s),
                        _ => false,
                    };
                    let on = live && (known == (name == "ifdef"));
                    conds.push((on, on, live));
                }
                "if" => {
                    let on = live && pp_eval(&d[1..], &defs, line)? != 0;
                    conds.push((on, on, live));
                }
                "elif" => {
                    let (_, done, parent) = conds.pop().ok_or_else(|| format!("line {}: #elif without #if", line))?;
                    let on = parent && !done && pp_eval(&d[1..], &defs, line)? != 0;
                    conds.push((on, done || on, parent));
                }
                "else" => {
                    let (_, done, parent) = conds.pop().ok_or_else(|| format!("line {}: #else without #if", line))?;
                    conds.push((parent && !done, true, parent));
                }
                "endif" => {
                    conds.pop().ok_or_else(|| format!("line {}: #endif without #if", line))?;
                }
                "error" if live => return Err(format!("line {}: #error", line)),
                _ => {} // extension, pragma, line, and anything in an arm not read
            }
            i = j;
            continue;
        }
        if !live {
            i += 1;
            continue;
        }
        if toks[i].t == Tok::Eof {
            out.push(toks[i].clone());
            break;
        }
        i = expand_at(&toks, i, &defs, &mut out, &mut Vec::new(), 0)?;
    }
    if !conds.is_empty() {
        return Err("an #if without its #endif".to_string());
    }
    if !matches!(out.last().map(|t| &t.t), Some(Tok::Eof)) {
        out.push(Token { t: Tok::Eof, line: 0, bol: true, sp: false });
    }
    Ok((out, version))
}

/// The token at i put out, a macro's name replaced by what it stands for. Returns the index
/// after what was read.
fn expand_at(toks: &[Token], i: usize, defs: &HashMap<String, Macro>, out: &mut Vec<Token>, hide: &mut Vec<String>, depth: u32) -> Result<usize, String> {
    let t = &toks[i];
    let name = match &t.t {
        Tok::Id(s) => s,
        _ => {
            out.push(t.clone());
            return Ok(i + 1);
        }
    };
    if name == "__LINE__" {
        out.push(Token { t: Tok::Int(t.line as i64, false), line: t.line, bol: false, sp: t.sp });
        return Ok(i + 1);
    }
    let m = match defs.get(name) {
        Some(m) if !hide.iter().any(|h| h == name) => m,
        _ => {
            out.push(t.clone());
            return Ok(i + 1);
        }
    };
    if depth > 64 {
        return Err(format!("line {}: macros nested too deep", t.line));
    }
    let (body, next): (Vec<Token>, usize) = match &m.params {
        None => (m.body.clone(), i + 1),
        Some(ps) => {
            if toks.get(i + 1).map(|x| x.t != Tok::P("(")).unwrap_or(true) {
                out.push(t.clone());
                return Ok(i + 1);
            }
            // the arguments: split at the commas outside brackets
            let mut args: Vec<Vec<Token>> = vec![Vec::new()];
            let (mut j, mut deep) = (i + 2, 0i32);
            loop {
                let x = toks.get(j).ok_or_else(|| format!("line {}: a macro's brackets do not close", t.line))?;
                match &x.t {
                    Tok::Eof => return Err(format!("line {}: a macro's brackets do not close", t.line)),
                    Tok::P("(") | Tok::P("[") => deep += 1,
                    Tok::P(")") if deep == 0 => break,
                    Tok::P(")") | Tok::P("]") => deep -= 1,
                    Tok::P(",") if deep == 0 => {
                        args.push(Vec::new());
                        j += 1;
                        continue;
                    }
                    _ => {}
                }
                if let Some(a) = args.last_mut() {
                    a.push(x.clone());
                }
                j += 1;
            }
            // each argument with its own macros put in first
            let mut full: Vec<Vec<Token>> = Vec::new();
            for a in args.iter() {
                let mut e = Vec::new();
                let mut k = 0;
                let mut aa = a.clone();
                aa.push(Token { t: Tok::Eof, line: t.line, bol: false, sp: false });
                while k < a.len() {
                    k = expand_at(&aa, k, defs, &mut e, hide, depth + 1)?;
                }
                full.push(e);
            }
            let mut body = Vec::new();
            for x in m.body.iter() {
                match &x.t {
                    Tok::Id(s) => match ps.iter().position(|p| p == s) {
                        Some(pi) => body.extend(full.get(pi).cloned().unwrap_or_default()),
                        None => body.push(x.clone()),
                    },
                    _ => body.push(x.clone()),
                }
            }
            (body, j + 1)
        }
    };
    // what it stands for, read again for macros of its own (not for itself)
    hide.push(name.clone());
    let mut bb = body;
    for x in bb.iter_mut() {
        x.line = t.line;
        x.bol = false;
    }
    let n = bb.len();
    bb.push(Token { t: Tok::Eof, line: t.line, bol: false, sp: false });
    let mut k = 0;
    while k < n {
        k = expand_at(&bb, k, defs, out, hide, depth + 1)?;
    }
    hide.pop();
    Ok(next)
}

/// An #if's condition: whole numbers, defined(X), and C's operators.
fn pp_eval(d: &[Token], defs: &HashMap<String, Macro>, line: u32) -> Result<i64, String> {
    // defined X and defined(X) first, then macros, then the arithmetic
    let mut flat: Vec<Token> = Vec::new();
    let mut i = 0;
    while i < d.len() {
        if d[i].t == Tok::Id("defined".to_string()) {
            let (name, skip) = match (d.get(i + 1).map(|t| &t.t), d.get(i + 2).map(|t| &t.t)) {
                (Some(Tok::P("(")), Some(Tok::Id(s))) => (s.clone(), 4),
                (Some(Tok::Id(s)), _) => (s.clone(), 2),
                _ => return Err(format!("line {}: defined needs a name", line)),
            };
            flat.push(Token { t: Tok::Int(defs.contains_key(&name) as i64, false), line, bol: false, sp: true });
            i += skip;
        } else {
            let mut dd = d.to_vec();
            dd.push(Token { t: Tok::Eof, line, bol: false, sp: false });
            i = expand_at(&dd, i, defs, &mut flat, &mut Vec::new(), 0)?;
        }
    }
    flat.push(Token { t: Tok::Eof, line, bol: false, sp: false });
    let mut pos = 0;
    fn level(op: &str) -> u8 {
        match op {
            "||" => 1,
            "&&" => 2,
            "|" => 3,
            "^" => 4,
            "&" => 5,
            "==" | "!=" => 6,
            "<" | ">" | "<=" | ">=" => 7,
            "<<" | ">>" => 8,
            "+" | "-" => 9,
            "*" | "/" | "%" => 10,
            _ => 0,
        }
    }
    fn unary(t: &[Token], pos: &mut usize) -> i64 {
        let x = t[*pos].t.clone();
        *pos += 1;
        match x {
            Tok::Int(v, _) => v,
            Tok::P("(") => {
                let v = binary(t, pos, 1);
                if t[*pos].t == Tok::P(")") {
                    *pos += 1;
                }
                v
            }
            Tok::P("!") => (unary(t, pos) == 0) as i64,
            Tok::P("-") => -unary(t, pos),
            Tok::P("+") => unary(t, pos),
            Tok::P("~") => !unary(t, pos),
            Tok::Eof => {
                *pos -= 1;
                0
            }
            _ => 0, // a name that stands for nothing
        }
    }
    fn binary(t: &[Token], pos: &mut usize, min: u8) -> i64 {
        let mut a = unary(t, pos);
        loop {
            let op = match &t[*pos].t {
                Tok::P(p) if level(p) >= min && level(p) > 0 => *p,
                _ => return a,
            };
            *pos += 1;
            let b = binary(t, pos, level(op) + 1);
            a = match op {
                "||" => (a != 0 || b != 0) as i64,
                "&&" => (a != 0 && b != 0) as i64,
                "|" => a | b,
                "^" => a ^ b,
                "&" => a & b,
                "==" => (a == b) as i64,
                "!=" => (a != b) as i64,
                "<" => (a < b) as i64,
                ">" => (a > b) as i64,
                "<=" => (a <= b) as i64,
                ">=" => (a >= b) as i64,
                "<<" => a.wrapping_shl(b as u32),
                ">>" => a.wrapping_shr(b as u32),
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                "/" => if b == 0 { 0 } else { a.wrapping_div(b) },
                _ => if b == 0 { 0 } else { a.wrapping_rem(b) },
            };
        }
    }
    Ok(binary(&flat, &mut pos, 1))
}

// ------------------------------------------------------------------------------- the tree

/// A type as written: its name and, for an array, its length (None: taken from what fills it).
#[derive(Clone, Debug)]
pub struct TypeName {
    pub name: String,
    pub array: Option<Option<Box<Expr>>>,
}

#[derive(Clone, Debug, Default)]
pub struct Quals {
    pub konst: bool,
    pub uniform: bool,
    pub input: bool,
    pub output: bool,
    pub inout: bool,
    pub flat: bool,
    pub location: Option<i32>,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub k: EK,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub enum EK {
    Int(i64, bool),
    Float(f32),
    Bool(bool),
    Id(String),
    Un(&'static str, Box<Expr>),
    /// ++ and -- : (the operator, before the value or after it)
    IncDec(&'static str, bool, Box<Expr>),
    Bin(&'static str, Box<Expr>, Box<Expr>),
    /// = and the compound assignments ("=" , "+=", ...)
    Assign(&'static str, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    /// a function called or a value made: its name (or type), its arguments
    Call(TypeName, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Field(Box<Expr>, String),
    /// x.length()
    Length(Box<Expr>),
    Comma(Box<Expr>, Box<Expr>),
}

#[derive(Clone, Debug)]
pub struct Declarator {
    pub name: String,
    pub array: Option<Option<Box<Expr>>>,
    pub init: Option<Expr>,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Decl(Quals, TypeName, Vec<Declarator>),
    Expr(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    While(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    Return(Option<Expr>, u32),
    Break(u32),
    Continue(u32),
    Discard,
    Block(Vec<Stmt>),
    /// the value switched on; each case's label (None: default) and where its statements start
    Switch(Expr, Vec<(Option<Expr>, usize)>, Vec<Stmt>),
    Empty,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub quals: Quals,
    pub ty: TypeName,
    pub name: String,
    pub array: Option<Option<Box<Expr>>>,
}

#[derive(Clone, Debug)]
pub struct StructDef {
    pub name: String,
    pub fields: Vec<(TypeName, Declarator)>,
}

#[derive(Clone, Debug)]
pub enum Top {
    Struct(StructDef),
    Global(Quals, TypeName, Vec<Declarator>),
    Func { ret: TypeName, name: String, params: Vec<Param>, body: Option<Vec<Stmt>>, line: u32 },
}

const TYPES: &[&str] = &[
    "void", "float", "int", "uint", "bool", "vec2", "vec3", "vec4", "ivec2", "ivec3", "ivec4", "uvec2", "uvec3", "uvec4", "bvec2", "bvec3", "bvec4", "mat2", "mat3", "mat4", "mat2x2", "mat2x3", "mat2x4",
    "mat3x2", "mat3x3", "mat3x4", "mat4x2", "mat4x3", "mat4x4", "sampler2D", "samplerCube", "sampler3D", "sampler2DArray", "sampler2DShadow", "samplerCubeShadow", "isampler2D", "usampler2D",
    "isampler3D", "usampler3D", "isamplerCube", "usamplerCube", "isampler2DArray", "usampler2DArray", "sampler2DArrayShadow",
];
const QUALS: &[&str] = &[
    "const", "uniform", "in", "out", "inout", "attribute", "varying", "centroid", "flat", "smooth", "invariant", "highp", "mediump", "lowp", "layout", "precise",
];

pub struct Parser {
    t: Vec<Token>,
    i: usize,
    structs: Vec<String>,
    /// a vertex shader ("varying" is then what it hands on, not what it is given)
    pub vertex: bool,
}

type R<T> = Result<T, String>;

impl Parser {
    pub fn new(t: Vec<Token>, vertex: bool) -> Parser {
        Parser { t, i: 0, structs: Vec::new(), vertex }
    }

    fn peek(&self) -> &Tok {
        &self.t[self.i.min(self.t.len() - 1)].t
    }
    fn peek2(&self) -> &Tok {
        &self.t[(self.i + 1).min(self.t.len() - 1)].t
    }
    fn line(&self) -> u32 {
        self.t[self.i.min(self.t.len() - 1)].line
    }
    fn next(&mut self) -> Tok {
        let t = self.t[self.i.min(self.t.len() - 1)].t.clone();
        if self.i < self.t.len() - 1 {
            self.i += 1;
        }
        t
    }
    fn is(&self, p: &str) -> bool {
        matches!(self.peek(), Tok::P(q) if *q == p)
    }
    fn is_id(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Id(q) if q == s)
    }
    fn eat(&mut self, p: &str) -> bool {
        if self.is(p) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn eat_id(&mut self, s: &str) -> bool {
        if self.is_id(s) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn want(&mut self, p: &str) -> R<()> {
        if self.eat(p) {
            Ok(())
        } else {
            Err(format!("line {}: {} expected, found {}", self.line(), p, show(self.peek())))
        }
    }
    fn ident(&mut self) -> R<String> {
        match self.next() {
            Tok::Id(s) => Ok(s),
            t => Err(format!("line {}: a name expected, found {}", self.line(), show(&t))),
        }
    }
    fn is_type(&self, t: &Tok) -> bool {
        matches!(t, Tok::Id(s) if TYPES.contains(&s.as_str()) || self.structs.iter().any(|x| x == s))
    }
    fn starts_decl(&self) -> bool {
        match self.peek() {
            Tok::Id(s) if QUALS.contains(&s.as_str()) || s == "struct" || s == "precision" => true,
            // a type and then a name (a type and then a bracket is a value being made), or an
            // array type and then a name: float[3] x
            t if self.is_type(t) => matches!(self.peek2(), Tok::Id(_)) || (matches!(self.peek2(), Tok::P("[")) && self.array_type_then_name()),
            _ => false,
        }
    }
    fn array_type_then_name(&self) -> bool {
        let mut j = self.i + 1;
        let mut deep = 0;
        while j < self.t.len() {
            match &self.t[j].t {
                Tok::P("[") => deep += 1,
                Tok::P("]") => {
                    deep -= 1;
                    if deep == 0 {
                        return matches!(self.t.get(j + 1).map(|x| &x.t), Some(Tok::Id(_)));
                    }
                }
                Tok::Eof => return false,
                _ => {}
            }
            j += 1;
        }
        false
    }

    fn quals(&mut self) -> R<Quals> {
        let mut q = Quals::default();
        loop {
            let s = match self.peek() {
                Tok::Id(s) if QUALS.contains(&s.as_str()) => s.clone(),
                _ => return Ok(q),
            };
            self.i += 1;
            match s.as_str() {
                "const" => q.konst = true,
                "uniform" => q.uniform = true,
                "in" | "attribute" => q.input = true,
                "out" => q.output = true,
                "inout" => q.inout = true,
                "varying" => {
                    if self.vertex {
                        q.output = true
                    } else {
                        q.input = true
                    }
                }
                "flat" => q.flat = true,
                "layout" => {
                    self.want("(")?;
                    while !self.is(")") {
                        let k = self.ident()?;
                        if self.eat("=") {
                            if let Tok::Int(v, _) = self.next() {
                                if k == "location" {
                                    q.location = Some(v as i32);
                                }
                            }
                        }
                        self.eat(",");
                    }
                    self.want(")")?;
                }
                _ => {}
            }
        }
    }

    fn array_suffix(&mut self) -> R<Option<Option<Box<Expr>>>> {
        if !self.eat("[") {
            return Ok(None);
        }
        if self.eat("]") {
            return Ok(Some(None));
        }
        let e = self.expr()?;
        self.want("]")?;
        Ok(Some(Some(Box::new(e))))
    }

    fn type_name(&mut self) -> R<TypeName> {
        let name = self.ident()?;
        let array = self.array_suffix()?;
        Ok(TypeName { name, array })
    }

    fn struct_def(&mut self) -> R<StructDef> {
        let name = if matches!(self.peek(), Tok::Id(_)) { self.ident()? } else { format!("__anon{}", self.i) };
        self.want("{")?;
        let mut fields = Vec::new();
        while !self.eat("}") {
            let _q = self.quals()?;
            let ty = self.type_name()?;
            loop {
                let line = self.line();
                let fname = self.ident()?;
                let array = self.array_suffix()?;
                fields.push((ty.clone(), Declarator { name: fname, array, init: None, line }));
                if !self.eat(",") {
                    break;
                }
            }
            self.want(";")?;
        }
        self.structs.push(name.clone());
        Ok(StructDef { name, fields })
    }

    fn declarators(&mut self, first: Option<(String, u32)>) -> R<Vec<Declarator>> {
        let mut v = Vec::new();
        let mut first = first;
        loop {
            let (name, line) = match first.take() {
                Some(f) => f,
                None => {
                    let line = self.line();
                    (self.ident()?, line)
                }
            };
            let array = self.array_suffix()?;
            let init = if self.eat("=") { Some(self.assign()?) } else { None };
            v.push(Declarator { name, array, init, line });
            if !self.eat(",") {
                break;
            }
        }
        self.want(";")?;
        Ok(v)
    }

    /// The whole shader.
    pub fn program(&mut self) -> R<Vec<Top>> {
        let mut out = Vec::new();
        while *self.peek() != Tok::Eof {
            if self.eat(";") {
                continue;
            }
            if self.eat_id("precision") {
                while !self.eat(";") {
                    if *self.peek() == Tok::Eof {
                        return Err("a precision line does not end".into());
                    }
                    self.i += 1;
                }
                continue;
            }
            let q = self.quals()?;
            if self.eat(";") {
                continue; // a qualifier on its own (invariant gl_Position; and the like)
            }
            if self.eat_id("struct") {
                let sd = self.struct_def()?;
                let tn = TypeName { name: sd.name.clone(), array: None };
                out.push(Top::Struct(sd));
                if !self.eat(";") {
                    let d = self.declarators(None)?;
                    out.push(Top::Global(q, tn, d));
                }
                continue;
            }
            if matches!(self.peek(), Tok::Id(_)) && matches!(self.peek2(), Tok::P(";") | Tok::P(",")) && !self.is_type(self.peek()) {
                // "invariant gl_Position;" with the name
                while !self.eat(";") {
                    self.i += 1;
                }
                continue;
            }
            let ty = self.type_name()?;
            let line = self.line();
            let name = self.ident()?;
            if self.eat("(") {
                let mut params = Vec::new();
                if !self.eat(")") {
                    loop {
                        let pq = self.quals()?;
                        let pt = self.type_name()?;
                        if pt.name == "void" && self.is(")") {
                            break;
                        }
                        let pname = if matches!(self.peek(), Tok::Id(_)) { self.ident()? } else { String::new() };
                        let array = self.array_suffix()?;
                        params.push(Param { quals: pq, ty: pt, name: pname, array });
                        if !self.eat(",") {
                            break;
                        }
                    }
                    self.want(")")?;
                }
                let body = if self.eat(";") {
                    None
                } else {
                    self.want("{")?;
                    Some(self.block_rest()?)
                };
                out.push(Top::Func { ret: ty, name, params, body, line });
            } else {
                let d = self.declarators(Some((name, line)))?;
                out.push(Top::Global(q, ty, d));
            }
        }
        Ok(out)
    }

    fn block_rest(&mut self) -> R<Vec<Stmt>> {
        let mut v = Vec::new();
        while !self.eat("}") {
            if *self.peek() == Tok::Eof {
                return Err("a { without its }".into());
            }
            v.push(self.stmt()?);
        }
        Ok(v)
    }

    fn stmt(&mut self) -> R<Stmt> {
        let line = self.line();
        if self.eat("{") {
            return Ok(Stmt::Block(self.block_rest()?));
        }
        if self.eat(";") {
            return Ok(Stmt::Empty);
        }
        if let Tok::Id(s) = self.peek().clone() {
            match s.as_str() {
                "if" => {
                    self.i += 1;
                    self.want("(")?;
                    let c = self.expr()?;
                    self.want(")")?;
                    let a = self.stmt()?;
                    let b = if self.eat_id("else") { Some(Box::new(self.stmt()?)) } else { None };
                    return Ok(Stmt::If(c, Box::new(a), b));
                }
                "for" => {
                    self.i += 1;
                    self.want("(")?;
                    let init = if self.eat(";") {
                        None
                    } else if self.starts_decl() {
                        Some(Box::new(self.decl_stmt()?))
                    } else {
                        let e = self.expr()?;
                        self.want(";")?;
                        Some(Box::new(Stmt::Expr(e)))
                    };
                    let cond = if self.is(";") { None } else { Some(self.expr()?) };
                    self.want(";")?;
                    let step = if self.is(")") { None } else { Some(self.expr()?) };
                    self.want(")")?;
                    let body = self.stmt()?;
                    return Ok(Stmt::For(init, cond, step, Box::new(body)));
                }
                "while" => {
                    self.i += 1;
                    self.want("(")?;
                    let c = self.expr()?;
                    self.want(")")?;
                    return Ok(Stmt::While(c, Box::new(self.stmt()?)));
                }
                "do" => {
                    self.i += 1;
                    let body = self.stmt()?;
                    if !self.eat_id("while") {
                        return Err(format!("line {}: while expected after do", self.line()));
                    }
                    self.want("(")?;
                    let c = self.expr()?;
                    self.want(")")?;
                    self.want(";")?;
                    return Ok(Stmt::DoWhile(Box::new(body), c));
                }
                "return" => {
                    self.i += 1;
                    let e = if self.is(";") { None } else { Some(self.expr()?) };
                    self.want(";")?;
                    return Ok(Stmt::Return(e, line));
                }
                "break" => {
                    self.i += 1;
                    self.want(";")?;
                    return Ok(Stmt::Break(line));
                }
                "continue" => {
                    self.i += 1;
                    self.want(";")?;
                    return Ok(Stmt::Continue(line));
                }
                "discard" => {
                    self.i += 1;
                    self.want(";")?;
                    return Ok(Stmt::Discard);
                }
                "switch" => {
                    self.i += 1;
                    self.want("(")?;
                    let v = self.expr()?;
                    self.want(")")?;
                    self.want("{")?;
                    let mut cases = Vec::new();
                    let mut body = Vec::new();
                    while !self.eat("}") {
                        if self.eat_id("case") {
                            let e = self.expr()?;
                            self.want(":")?;
                            cases.push((Some(e), body.len()));
                        } else if self.eat_id("default") {
                            self.want(":")?;
                            cases.push((None, body.len()));
                        } else {
                            if *self.peek() == Tok::Eof {
                                return Err("a switch without its }".into());
                            }
                            body.push(self.stmt()?);
                        }
                    }
                    return Ok(Stmt::Switch(v, cases, body));
                }
                _ => {}
            }
        }
        if self.starts_decl() {
            return self.decl_stmt();
        }
        let e = self.expr()?;
        self.want(";")?;
        Ok(Stmt::Expr(e))
    }

    fn decl_stmt(&mut self) -> R<Stmt> {
        if self.eat_id("precision") {
            while !self.eat(";") {
                if *self.peek() == Tok::Eof {
                    return Err("a precision line does not end".into());
                }
                self.i += 1;
            }
            return Ok(Stmt::Empty);
        }
        let q = self.quals()?;
        if self.eat_id("struct") {
            return Err(format!("line {}: a struct inside a function is not read here", self.line()));
        }
        let ty = self.type_name()?;
        let d = self.declarators(None)?;
        Ok(Stmt::Decl(q, ty, d))
    }

    pub fn expr(&mut self) -> R<Expr> {
        let mut e = self.assign()?;
        while self.is(",") {
            let line = self.line();
            self.i += 1;
            let r = self.assign()?;
            e = Expr { k: EK::Comma(Box::new(e), Box::new(r)), line };
        }
        Ok(e)
    }

    fn assign(&mut self) -> R<Expr> {
        let l = self.cond()?;
        let line = self.line();
        for op in ["=", "+=", "-=", "*=", "/=", "%=", "<<=", ">>=", "&=", "|=", "^="] {
            if self.is(op) {
                self.i += 1;
                let r = self.assign()?;
                return Ok(Expr { k: EK::Assign(op, Box::new(l), Box::new(r)), line });
            }
        }
        Ok(l)
    }

    fn cond(&mut self) -> R<Expr> {
        let c = self.binary(1)?;
        if self.is("?") {
            let line = self.line();
            self.i += 1;
            let a = self.expr()?;
            self.want(":")?;
            let b = self.assign()?;
            return Ok(Expr { k: EK::Cond(Box::new(c), Box::new(a), Box::new(b)), line });
        }
        Ok(c)
    }

    fn binary(&mut self, min: u8) -> R<Expr> {
        fn level(op: &str) -> u8 {
            match op {
                "||" => 1,
                "^^" => 2,
                "&&" => 3,
                "|" => 4,
                "^" => 5,
                "&" => 6,
                "==" | "!=" => 7,
                "<" | ">" | "<=" | ">=" => 8,
                "<<" | ">>" => 9,
                "+" | "-" => 10,
                "*" | "/" | "%" => 11,
                _ => 0,
            }
        }
        let mut a = self.unary()?;
        loop {
            let op = match self.peek() {
                Tok::P(p) if level(p) >= min && level(p) > 0 => *p,
                _ => return Ok(a),
            };
            let line = self.line();
            self.i += 1;
            let b = self.binary(level(op) + 1)?;
            a = Expr { k: EK::Bin(op, Box::new(a), Box::new(b)), line };
        }
    }

    fn unary(&mut self) -> R<Expr> {
        let line = self.line();
        for op in ["++", "--"] {
            if self.is(op) {
                self.i += 1;
                let e = self.unary()?;
                return Ok(Expr { k: EK::IncDec(op, true, Box::new(e)), line });
            }
        }
        for op in ["+", "-", "!", "~"] {
            if self.is(op) {
                self.i += 1;
                let e = self.unary()?;
                return Ok(Expr { k: EK::Un(op, Box::new(e)), line });
            }
        }
        self.postfix()
    }

    fn postfix(&mut self) -> R<Expr> {
        let mut e = self.primary()?;
        loop {
            let line = self.line();
            if self.eat("[") {
                let i = self.expr()?;
                self.want("]")?;
                e = Expr { k: EK::Index(Box::new(e), Box::new(i)), line };
            } else if self.eat(".") {
                let name = self.ident()?;
                if name == "length" && self.is("(") {
                    self.i += 1;
                    self.want(")")?;
                    e = Expr { k: EK::Length(Box::new(e)), line };
                } else {
                    e = Expr { k: EK::Field(Box::new(e), name), line };
                }
            } else if self.is("++") || self.is("--") {
                let op = if self.is("++") { "++" } else { "--" };
                self.i += 1;
                e = Expr { k: EK::IncDec(op, false, Box::new(e)), line };
            } else {
                return Ok(e);
            }
        }
    }

    fn primary(&mut self) -> R<Expr> {
        let line = self.line();
        match self.next() {
            Tok::Int(v, u) => Ok(Expr { k: EK::Int(v, u), line }),
            Tok::Float(f) => Ok(Expr { k: EK::Float(f), line }),
            Tok::P("(") => {
                let e = self.expr()?;
                self.want(")")?;
                Ok(e)
            }
            Tok::Id(s) => {
                if s == "true" || s == "false" {
                    return Ok(Expr { k: EK::Bool(s == "true"), line });
                }
                // a call, or a value made from a type (with its array brackets: vec3[2](..))
                let mut array = None;
                if self.is("[") && self.is_type(&Tok::Id(s.clone())) {
                    array = self.array_suffix()?;
                }
                if self.eat("(") {
                    let mut args = Vec::new();
                    if !self.eat(")") {
                        if self.is_id("void") && matches!(self.peek2(), Tok::P(")")) {
                            self.i += 2;
                        } else {
                            loop {
                                args.push(self.assign()?);
                                if !self.eat(",") {
                                    break;
                                }
                            }
                            self.want(")")?;
                        }
                    }
                    return Ok(Expr { k: EK::Call(TypeName { name: s, array }, args), line });
                }
                if array.is_some() {
                    return Err(format!("line {}: ( expected after the type", line));
                }
                Ok(Expr { k: EK::Id(s), line })
            }
            t => Err(format!("line {}: a value expected, found {}", line, show(&t))),
        }
    }
}

fn show(t: &Tok) -> String {
    match t {
        Tok::Id(s) => s.clone(),
        Tok::Int(v, _) => v.to_string(),
        Tok::Float(f) => f.to_string(),
        Tok::P(p) => p.to_string(),
        Tok::Eof => "the end".to_string(),
    }
}

/// A shader's text as its tree: (the declarations, the language version).
pub fn parse(src: &str, vertex: bool) -> Result<(Vec<Top>, u32), String> {
    let (toks, version) = preprocess(lex(src)?)?;
    let mut p = Parser::new(toks, vertex);
    Ok((p.program()?, version))
}
