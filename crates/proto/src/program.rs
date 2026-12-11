//! Probe programs: the "code" a debugger inserts at runtime.
//!
//! A probe program is a small, side-effect-free expression (a predicate or a
//! log-template hole) over the fields a site declares and the request context.
//! It is parsed and verified *inside the agent* against the site schema, so the
//! debugger never ships executable code. There are no loops, calls, writes,
//! allocation or unbounded recursion: evaluation cost is linear in program size,
//! which is itself capped. This is the eBPF model, not guest eval.
//!
//! Two execution tiers share one semantics:
//! * `Tier::Interpreted` — a verified stack bytecode interpreter. Always
//!   available, including in sealed full-AOT executables.
//! * `Tier::Compiled` — the verified program is lowered once to a tree of
//!   pre-built Rust closures ("closure compilation"), removing dispatch and
//!   decode overhead. It needs no writable+executable memory, so it is allowed
//!   on W^X platforms and in AOT images; a machine-code tier can be added
//!   behind the same interface for hybrid profiles.
//!
//! Differential tests require both tiers to agree on every input.

use crate::cohort::RequestCtx;
use crate::site::{FieldTy, SiteDecl};
use std::fmt;
use std::sync::Arc;

pub const MAX_SOURCE_BYTES: usize = 2048;
pub const MAX_OPS: usize = 256;
pub const MAX_STACK: usize = 32;
pub const MAX_DEPTH: usize = 24;

/// Borrowed runtime value: evaluation never allocates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value<'a> {
    Int(i64),
    Bool(bool),
    Str(&'a str),
    /// Absent context value (e.g. no user on this request).
    Nil,
}

impl fmt::Display for Value<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(n) => write!(f, "{n}"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Str(s) => write!(f, "{s}"),
            Value::Nil => write!(f, "nil"),
        }
    }
}

impl Value<'_> {
    pub fn truthy(self) -> bool { matches!(self, Value::Bool(true)) }
    pub fn to_json(self) -> serde_json::Value {
        match self {
            Value::Int(n) => n.into(),
            Value::Bool(b) => b.into(),
            Value::Str(s) => s.into(),
            Value::Nil => serde_json::Value::Null,
        }
    }
}

/// What a program can read when it runs.
pub struct Env<'a> {
    pub fields: &'a [Value<'a>],
    pub ctx: &'a RequestCtx,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CtxKey { User, Tenant, Request, Actor, ActorId, Supervisor, Tag(Arc<str>) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ty { Int, Bool, Str, /// Str that may be nil.
    OptStr, /// Int that may be nil.
    OptInt }

impl Ty {
    fn base(self) -> Ty { match self { Ty::OptStr => Ty::Str, Ty::OptInt => Ty::Int, t => t } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Bin { Eq, Ne, Lt, Le, Gt, Ge, And, Or, Contains, StartsWith, EndsWith }

#[derive(Clone, Debug, PartialEq, Eq)]
enum Ast {
    Int(i64),
    Bool(bool),
    Str(Arc<str>),
    Field(u16, FieldTy),
    Ctx(CtxKey),
    Not(Box<Ast>),
    Len(Box<Ast>),
    Bin(Bin, Box<Ast>, Box<Ast>),
}

/// Verified stack bytecode. Jumps are forward-only, so every program halts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Int(i64),
    Bool(bool),
    Str(Arc<str>),
    Field(u16),
    Ctx(u8, Option<Arc<str>>),
    Not,
    Len,
    Eq, Ne, Lt, Le, Gt, Ge,
    Contains, StartsWith, EndsWith,
    /// If top is not `true`, jump forward to target leaving `false`; else pop.
    AndJump(u16),
    /// If top is `true`, jump forward to target leaving `true`; else pop.
    OrJump(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier { Interpreted, Compiled, /** Patch has no predicate to compile. */ NoPredicate }

type JitFn = Box<dyn for<'a> Fn(&Env<'a>) -> Value<'a> + Send + Sync>;

/// A parsed and verified program bound to one site schema.
pub struct Program {
    source: String,
    ast: Ast,
    ops: Vec<Op>,
    ty: Ty,
}

impl fmt::Debug for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Program").field("source", &self.source).field("ops", &self.ops.len()).finish()
    }
}

/// A program lowered to the compiled tier.
pub struct Compiled(JitFn);

impl Compiled {
    #[inline]
    pub fn eval<'a>(&self, env: &Env<'a>) -> Value<'a> { (self.0)(env) }
}

impl Program {
    /// Parse and verify against `site`. Errors name the offending construct.
    pub fn compile(source: &str, site: &SiteDecl) -> Result<Self, String> {
        if source.len() > MAX_SOURCE_BYTES { return Err("probe program too long".into()); }
        let toks = lex(source)?;
        let mut p = Parser { toks, pos: 0, site, depth: 0 };
        let ast = p.expr()?;
        if p.pos != p.toks.len() { return Err(format!("unexpected `{}`", p.toks[p.pos])); }
        let ty = type_of(&ast)?;
        let mut ops = Vec::new();
        emit(&ast, &mut ops)?;
        verify(&ops, site)?;
        Ok(Self { source: source.into(), ast, ops, ty })
    }

    /// Compile a predicate; it must be boolean.
    pub fn predicate(source: &str, site: &SiteDecl) -> Result<Self, String> {
        let p = Self::compile(source, site)?;
        if p.ty != Ty::Bool { return Err(format!("`{source}` is not a boolean predicate")); }
        Ok(p)
    }

    pub fn source(&self) -> &str { &self.source }
    pub fn ops(&self) -> &[Op] { &self.ops }

    /// Tier 1: interpret verified bytecode.
    pub fn eval_interpreted<'a>(&'a self, env: &Env<'a>) -> Value<'a> {
        interpret(&self.ops, env)
    }

    /// Tier 2: lower to closures. Done once, off the probe path when possible.
    pub fn compile_tier(&self) -> Compiled { Compiled(lower(&self.ast)) }
}

// ---------------------------------------------------------------- lexer

#[derive(Clone, Debug, PartialEq)]
enum Tok { Int(i64), Str(String), Ident(String), Sym(&'static str) }

impl fmt::Display for Tok {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Tok::Int(n) => write!(f, "{n}"),
            Tok::Str(s) => write!(f, "{s:?}"),
            Tok::Ident(s) => write!(f, "{s}"),
            Tok::Sym(s) => write!(f, "{s}"),
        }
    }
}

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    const SYMS: [&str; 15] = ["==", "!=", "<=", ">=", "&&", "||", "<", ">", "!", "(", ")", ",", ".", "-", "+"];
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() { i += 1; continue; }
        if c.is_ascii_digit() {
            let s = i;
            while i < b.len() && b[i].is_ascii_digit() { i += 1; }
            out.push(Tok::Int(src[s..i].parse().map_err(|_| "integer literal out of range")?));
            continue;
        }
        if c == b'"' {
            i += 1;
            let mut s = String::new();
            loop {
                match b.get(i) {
                    None => return Err("unterminated string".into()),
                    Some(b'"') => { i += 1; break; }
                    Some(b'\\') => {
                        match b.get(i + 1) {
                            Some(b'"') => s.push('"'),
                            Some(b'\\') => s.push('\\'),
                            Some(b'n') => s.push('\n'),
                            _ => return Err("bad escape".into()),
                        }
                        i += 2;
                    }
                    Some(_) => {
                        let ch = src[i..].chars().next().unwrap();
                        s.push(ch);
                        i += ch.len_utf8();
                    }
                }
            }
            out.push(Tok::Str(s));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') { i += 1; }
            out.push(Tok::Ident(src[s..i].into()));
            continue;
        }
        match SYMS.iter().find(|s| src[i..].starts_with(**s)) {
            Some(s) => { out.push(Tok::Sym(s)); i += s.len(); }
            None => return Err(format!("unexpected character `{}`", src[i..].chars().next().unwrap())),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- parser

struct Parser<'s> { toks: Vec<Tok>, pos: usize, site: &'s SiteDecl, depth: usize }

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> { self.toks.get(self.pos) }
    fn eat(&mut self, s: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Sym(x)) if *x == s) { self.pos += 1; true } else { false }
    }
    fn expect(&mut self, s: &str) -> Result<(), String> {
        if self.eat(s) { Ok(()) } else { Err(format!("expected `{s}`")) }
    }
    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH { Err("probe program nested too deeply".into()) } else { Ok(()) }
    }
    fn expr(&mut self) -> Result<Ast, String> {
        self.enter()?;
        let mut l = self.and()?;
        while self.eat("||") { l = Ast::Bin(Bin::Or, l.into(), self.and()?.into()); }
        self.depth -= 1;
        Ok(l)
    }
    fn and(&mut self) -> Result<Ast, String> {
        let mut l = self.not()?;
        while self.eat("&&") { l = Ast::Bin(Bin::And, l.into(), self.not()?.into()); }
        Ok(l)
    }
    fn not(&mut self) -> Result<Ast, String> {
        if self.eat("!") {
            self.enter()?;
            let a = self.not()?;
            self.depth -= 1;
            return Ok(Ast::Not(a.into()));
        }
        self.cmp()
    }
    fn cmp(&mut self) -> Result<Ast, String> {
        let l = self.atom()?;
        let op = match self.peek() {
            Some(Tok::Sym("==")) => Bin::Eq, Some(Tok::Sym("!=")) => Bin::Ne,
            Some(Tok::Sym("<")) => Bin::Lt, Some(Tok::Sym("<=")) => Bin::Le,
            Some(Tok::Sym(">")) => Bin::Gt, Some(Tok::Sym(">=")) => Bin::Ge,
            _ => return Ok(l),
        };
        self.pos += 1;
        Ok(Ast::Bin(op, l.into(), self.atom()?.into()))
    }
    fn atom(&mut self) -> Result<Ast, String> {
        let t = self.peek().cloned().ok_or("unexpected end of probe program")?;
        self.pos += 1;
        match t {
            Tok::Int(n) => Ok(Ast::Int(n)),
            Tok::Sym("-") => match self.peek().cloned() {
                Some(Tok::Int(n)) => { self.pos += 1; Ok(Ast::Int(-n)) }
                _ => Err("`-` must precede an integer literal".into()),
            },
            Tok::Str(s) => Ok(Ast::Str(s.into())),
            Tok::Sym("(") => { let e = self.expr()?; self.expect(")")?; Ok(e) }
            Tok::Ident(id) => self.ident(id),
            t => Err(format!("unexpected `{t}`")),
        }
    }
    fn ident(&mut self, id: String) -> Result<Ast, String> {
        match id.as_str() {
            "true" => return Ok(Ast::Bool(true)),
            "false" => return Ok(Ast::Bool(false)),
            "contains" | "starts_with" | "ends_with" => {
                self.enter()?;
                self.expect("(")?;
                let a = self.expr()?;
                self.expect(",")?;
                let b = self.expr()?;
                self.expect(")")?;
                self.depth -= 1;
                let op = match id.as_str() { "contains" => Bin::Contains, "starts_with" => Bin::StartsWith, _ => Bin::EndsWith };
                return Ok(Ast::Bin(op, a.into(), b.into()));
            }
            "len" => {
                self.enter()?;
                self.expect("(")?;
                let a = self.expr()?;
                self.expect(")")?;
                self.depth -= 1;
                return Ok(Ast::Len(a.into()));
            }
            "ctx" => {
                self.expect(".")?;
                let key = match self.peek().cloned() { Some(Tok::Ident(k)) => { self.pos += 1; k } _ => return Err("expected ctx field".into()) };
                let k = match key.as_str() {
                    "user" => CtxKey::User, "tenant" => CtxKey::Tenant, "request" => CtxKey::Request,
                    "actor" => CtxKey::Actor, "actor_id" => CtxKey::ActorId, "supervisor" => CtxKey::Supervisor,
                    "tag" => {
                        self.expect(".")?;
                        match self.peek().cloned() { Some(Tok::Ident(t)) => { self.pos += 1; CtxKey::Tag(t.into()) } _ => return Err("expected tag name".into()) }
                    }
                    other => return Err(format!("unknown context field `ctx.{other}`")),
                };
                return Ok(Ast::Ctx(k));
            }
            _ => {}
        }
        match self.site.field_index(&id) {
            Some((i, ty)) => Ok(Ast::Field(u16::try_from(i).map_err(|_| "too many fields")?, ty)),
            None => Err(format!(
                "`{id}` is not a field of site #{} ({}); readable fields: [{}]",
                self.site.ordinal, self.site.symbol,
                self.site.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ")
            )),
        }
    }
}

// ---------------------------------------------------------------- typing

fn ctx_ty(k: &CtxKey) -> Ty { if *k == CtxKey::ActorId { Ty::OptInt } else { Ty::OptStr } }
fn field_ty(t: FieldTy) -> Ty { match t { FieldTy::Int => Ty::Int, FieldTy::Str => Ty::Str, FieldTy::Bool => Ty::Bool } }

fn type_of(a: &Ast) -> Result<Ty, String> {
    Ok(match a {
        Ast::Int(_) => Ty::Int,
        Ast::Bool(_) => Ty::Bool,
        Ast::Str(_) => Ty::Str,
        Ast::Field(_, t) => field_ty(*t),
        Ast::Ctx(k) => ctx_ty(k),
        Ast::Not(x) => { if type_of(x)? != Ty::Bool { return Err("`!` needs a boolean".into()); } Ty::Bool }
        Ast::Len(x) => { if type_of(x)?.base() != Ty::Str { return Err("len() needs a string".into()); } Ty::Int }
        Ast::Bin(op, l, r) => {
            let (lt, rt) = (type_of(l)?.base(), type_of(r)?.base());
            match op {
                Bin::And | Bin::Or => if lt != Ty::Bool || rt != Ty::Bool { return Err("`&&`/`||` need booleans".into()); },
                Bin::Eq | Bin::Ne => if lt != rt { return Err(format!("cannot compare {lt:?} with {rt:?}")); },
                Bin::Lt | Bin::Le | Bin::Gt | Bin::Ge => if lt != Ty::Int || rt != Ty::Int { return Err("ordering needs integers".into()); },
                Bin::Contains | Bin::StartsWith | Bin::EndsWith => if lt != Ty::Str || rt != Ty::Str { return Err("string function needs strings".into()); },
            }
            Ty::Bool
        }
    })
}

// ---------------------------------------------------------------- bytecode

fn ctx_code(k: &CtxKey) -> (u8, Option<Arc<str>>) {
    match k {
        CtxKey::User => (0, None), CtxKey::Tenant => (1, None), CtxKey::Request => (2, None),
        CtxKey::Actor => (3, None), CtxKey::ActorId => (4, None), CtxKey::Supervisor => (5, None),
        CtxKey::Tag(t) => (6, Some(t.clone())),
    }
}

fn emit(a: &Ast, ops: &mut Vec<Op>) -> Result<(), String> {
    match a {
        Ast::Int(n) => ops.push(Op::Int(*n)),
        Ast::Bool(b) => ops.push(Op::Bool(*b)),
        Ast::Str(s) => ops.push(Op::Str(s.clone())),
        Ast::Field(i, _) => ops.push(Op::Field(*i)),
        Ast::Ctx(k) => { let (c, t) = ctx_code(k); ops.push(Op::Ctx(c, t)) }
        Ast::Not(x) => { emit(x, ops)?; ops.push(Op::Not) }
        Ast::Len(x) => { emit(x, ops)?; ops.push(Op::Len) }
        Ast::Bin(op @ (Bin::And | Bin::Or), l, r) => {
            emit(l, ops)?;
            let at = ops.len();
            ops.push(Op::Int(0)); // placeholder
            emit(r, ops)?;
            let target = u16::try_from(ops.len()).map_err(|_| "program too large")?;
            ops[at] = if *op == Bin::And { Op::AndJump(target) } else { Op::OrJump(target) };
        }
        Ast::Bin(op, l, r) => {
            emit(l, ops)?;
            emit(r, ops)?;
            ops.push(match op {
                Bin::Eq => Op::Eq, Bin::Ne => Op::Ne, Bin::Lt => Op::Lt, Bin::Le => Op::Le,
                Bin::Gt => Op::Gt, Bin::Ge => Op::Ge, Bin::Contains => Op::Contains,
                Bin::StartsWith => Op::StartsWith, Bin::EndsWith => Op::EndsWith,
                Bin::And | Bin::Or => unreachable!(),
            });
        }
    }
    if ops.len() > MAX_OPS { return Err(format!("probe program exceeds {MAX_OPS} operations")); }
    Ok(())
}

/// Defense in depth: check bytecode invariants independently of the emitter.
/// Every path is checked for stack bounds and field indices; jumps must be
/// strictly forward and land inside the program.
pub fn verify(ops: &[Op], site: &SiteDecl) -> Result<(), String> {
    if ops.is_empty() || ops.len() > MAX_OPS { return Err("bad program size".into()); }
    // Stack depth at each instruction; forward-only jumps make one pass sufficient.
    let mut depth_at: Vec<Option<usize>> = vec![None; ops.len() + 1];
    depth_at[0] = Some(0);
    for (pc, op) in ops.iter().enumerate() {
        let Some(d) = depth_at[pc] else { return Err(format!("unreachable instruction {pc}")) };
        let (pop, push) = match op {
            Op::Int(_) | Op::Bool(_) | Op::Str(_) | Op::Ctx(..) => (0, 1),
            Op::Field(i) => {
                if *i as usize >= site.fields.len() { return Err(format!("field index {i} out of range")); }
                (0, 1)
            }
            Op::Not | Op::Len => (1, 1),
            Op::AndJump(t) | Op::OrJump(t) => {
                let t = *t as usize;
                if t <= pc || t > ops.len() { return Err(format!("jump at {pc} is not forward-in-range")); }
                if d < 1 { return Err("stack underflow".into()); }
                merge(&mut depth_at[t], d)?; // jump keeps the value
                (1, 0) // fallthrough pops it
            }
            _ => (2, 1),
        };
        if d < pop { return Err(format!("stack underflow at {pc}")); }
        let nd = d - pop + push;
        if nd > MAX_STACK { return Err("stack overflow".into()); }
        merge(&mut depth_at[pc + 1], nd)?;
    }
    if depth_at[ops.len()] != Some(1) { return Err("program must leave exactly one value".into()); }
    Ok(())
}

fn merge(slot: &mut Option<usize>, d: usize) -> Result<(), String> {
    match *slot {
        None => { *slot = Some(d); Ok(()) }
        Some(x) if x == d => Ok(()),
        Some(_) => Err("inconsistent stack depth at join".into()),
    }
}

fn ctx_value<'a>(ctx: &'a RequestCtx, code: u8, tag: Option<&'a str>) -> Value<'a> {
    let s = |o: &'a Option<String>| o.as_deref().map_or(Value::Nil, Value::Str);
    match code {
        0 => s(&ctx.user), 1 => s(&ctx.tenant), 2 => s(&ctx.request), 3 => s(&ctx.actor),
        4 => ctx.actor_id.map_or(Value::Nil, |n| Value::Int(n as i64)),
        5 => s(&ctx.supervisor),
        _ => tag.and_then(|t| ctx.tag(t)).map_or(Value::Nil, Value::Str),
    }
}

fn binop<'a>(op: &Op, a: Value<'a>, b: Value<'a>) -> Value<'a> {
    use Value::*;
    Bool(match (op, a, b) {
        (Op::Eq, x, y) => x == y,
        (Op::Ne, x, y) => x != y,
        (Op::Lt, Int(x), Int(y)) => x < y,
        (Op::Le, Int(x), Int(y)) => x <= y,
        (Op::Gt, Int(x), Int(y)) => x > y,
        (Op::Ge, Int(x), Int(y)) => x >= y,
        (Op::Contains, Str(x), Str(y)) => x.contains(y),
        (Op::StartsWith, Str(x), Str(y)) => x.starts_with(y),
        (Op::EndsWith, Str(x), Str(y)) => x.ends_with(y),
        // Any comparison against nil (absent context) is false.
        _ => false,
    })
}

fn interpret<'a>(ops: &'a [Op], env: &Env<'a>) -> Value<'a> {
    let mut stack: [Value<'a>; MAX_STACK] = [Value::Nil; MAX_STACK];
    let mut sp = 0usize;
    let mut pc = 0usize;
    while pc < ops.len() {
        let op = &ops[pc];
        pc += 1;
        match op {
            Op::Int(n) => { stack[sp] = Value::Int(*n); sp += 1 }
            Op::Bool(b) => { stack[sp] = Value::Bool(*b); sp += 1 }
            Op::Str(s) => { stack[sp] = Value::Str(s); sp += 1 }
            Op::Field(i) => { stack[sp] = env.fields.get(*i as usize).copied().unwrap_or(Value::Nil); sp += 1 }
            Op::Ctx(c, t) => { stack[sp] = ctx_value(env.ctx, *c, t.as_deref()); sp += 1 }
            Op::Not => stack[sp - 1] = Value::Bool(!stack[sp - 1].truthy()),
            Op::Len => stack[sp - 1] = match stack[sp - 1] { Value::Str(s) => Value::Int(s.len() as i64), _ => Value::Nil },
            Op::AndJump(t) => {
                if !stack[sp - 1].truthy() { stack[sp - 1] = Value::Bool(false); pc = *t as usize } else { sp -= 1 }
            }
            Op::OrJump(t) => {
                if stack[sp - 1].truthy() { pc = *t as usize } else { sp -= 1 }
            }
            op => { sp -= 1; stack[sp - 1] = binop(op, stack[sp - 1], stack[sp]) }
        }
    }
    stack[0]
}

// ---------------------------------------------------------------- closure tier

fn is_const(a: &Ast) -> bool {
    match a {
        Ast::Int(_) | Ast::Bool(_) | Ast::Str(_) => true,
        Ast::Field(..) | Ast::Ctx(_) => false,
        Ast::Not(x) | Ast::Len(x) => is_const(x),
        Ast::Bin(_, l, r) => is_const(l) && is_const(r),
    }
}

/// Fold a constant non-string subtree at lowering time.
fn fold(a: &Ast) -> Option<Value<'static>> {
    if !is_const(a) || matches!(a, Ast::Str(_)) { return None; }
    let mut ops = Vec::new();
    emit(a, &mut ops).ok()?;
    let ctx = RequestCtx::default();
    match interpret(&ops, &Env { fields: &[], ctx: &ctx }) {
        Value::Int(n) => Some(Value::Int(n)),
        Value::Bool(b) => Some(Value::Bool(b)),
        _ => None,
    }
}

fn lower(a: &Ast) -> JitFn {
    if let Some(v) = fold(a) { return Box::new(move |_| v); }
    // Specialize the hottest predicate shapes: `field == const` / `field <op> const`.
    if let Ast::Bin(op, l, r) = a {
        if let (Ast::Field(i, _), Ast::Int(k)) = (&**l, &**r) {
            let (i, k) = (*i as usize, *k);
            let f: fn(i64, i64) -> bool = match op {
                Bin::Eq => |x, y| x == y, Bin::Ne => |x, y| x != y,
                Bin::Lt => |x, y| x < y, Bin::Le => |x, y| x <= y,
                Bin::Gt => |x, y| x > y, Bin::Ge => |x, y| x >= y,
                _ => return lower_generic(a),
            };
            return Box::new(move |env| Value::Bool(matches!(env.fields.get(i), Some(Value::Int(x)) if f(*x, k))));
        }
        if let (Ast::Field(i, _), Ast::Str(k), Bin::Eq) = (&**l, &**r, op) {
            let (i, k) = (*i as usize, k.clone());
            return Box::new(move |env| Value::Bool(matches!(env.fields.get(i), Some(Value::Str(x)) if *x == &*k)));
        }
    }
    lower_generic(a)
}

fn lower_generic(a: &Ast) -> JitFn {
    match a {
        Ast::Int(n) => { let n = *n; Box::new(move |_| Value::Int(n)) }
        Ast::Bool(b) => { let b = *b; Box::new(move |_| Value::Bool(b)) }
        Ast::Str(s) => {
            // Leak-free 'a binding: compare through the Arc without borrowing it into Value.
            let s = s.clone();
            Box::new(move |env| {
                // Constants must outlive `'a`; route them through a context-free lookup.
                str_const(env, &s)
            })
        }
        Ast::Field(i, _) => { let i = *i as usize; Box::new(move |env| env.fields.get(i).copied().unwrap_or(Value::Nil)) }
        Ast::Ctx(k) => {
            let (c, t) = ctx_code(k);
            Box::new(move |env| match &t {
                // Tags are looked up by key; the key itself never becomes a Value.
                Some(tag) => env.ctx.tag(tag).map_or(Value::Nil, Value::Str),
                None => ctx_value(env.ctx, c, None),
            })
        }
        Ast::Not(x) => { let x = lower(x); Box::new(move |env| Value::Bool(!x(env).truthy())) }
        Ast::Len(x) => { let x = lower(x); Box::new(move |env| match x(env) { Value::Str(s) => Value::Int(s.len() as i64), _ => Value::Nil }) }
        Ast::Bin(Bin::And, l, r) => { let (l, r) = (lower(l), lower(r)); Box::new(move |env| Value::Bool(l(env).truthy() && r(env).truthy())) }
        Ast::Bin(Bin::Or, l, r) => { let (l, r) = (lower(l), lower(r)); Box::new(move |env| Value::Bool(l(env).truthy() || r(env).truthy())) }
        Ast::Bin(op, l, r) => {
            // String constants are compared without materializing a borrowed Value.
            let op = match op {
                Bin::Eq => Op::Eq, Bin::Ne => Op::Ne, Bin::Lt => Op::Lt, Bin::Le => Op::Le,
                Bin::Gt => Op::Gt, Bin::Ge => Op::Ge, Bin::Contains => Op::Contains,
                Bin::StartsWith => Op::StartsWith, Bin::EndsWith => Op::EndsWith,
                Bin::And | Bin::Or => unreachable!(),
            };
            match (&**l, &**r) {
                (l, Ast::Str(k)) => {
                    let (l, k) = (lower(l), k.clone());
                    Box::new(move |env| str_binop(&op, l(env), &k, false))
                }
                (Ast::Str(k), r) => {
                    let (r, k) = (lower(r), k.clone());
                    Box::new(move |env| str_binop(&op, r(env), &k, true))
                }
                _ => {
                    let (l, r) = (lower(l), lower(r));
                    Box::new(move |env| binop(&op, l(env), r(env)))
                }
            }
        }
    }
}

/// A bare string constant evaluated for its value (only reachable for
/// programs whose result *is* a constant string, e.g. a template hole).
fn str_const<'a>(_env: &Env<'a>, _s: &Arc<str>) -> Value<'a> {
    // The closure tier cannot hand out a borrow of its own captured constant
    // with the caller's lifetime; constant-only holes are folded at template
    // parse time, so this is unreachable for verified programs.
    Value::Nil
}

fn str_binop<'a>(op: &Op, v: Value<'a>, k: &str, const_on_left: bool) -> Value<'a> {
    let Value::Str(s) = v else {
        return Value::Bool(matches!(op, Op::Ne));
    };
    let (a, b) = if const_on_left { (k, s) } else { (s, k) };
    Value::Bool(match op {
        Op::Eq => a == b,
        Op::Ne => a != b,
        Op::Contains => a.contains(b),
        Op::StartsWith => a.starts_with(b),
        Op::EndsWith => a.ends_with(b),
        _ => false,
    })
}

// ---------------------------------------------------------------- templates

/// A runtime log statement: `"retry {attempt} for {ctx.user}"`.
pub struct Template {
    parts: Vec<Part>,
}

enum Part { Lit(String), Hole(Program) }

pub const MAX_TEMPLATE_HOLES: usize = 16;

impl Template {
    pub fn compile(src: &str, site: &SiteDecl) -> Result<Self, String> {
        if src.len() > MAX_SOURCE_BYTES { return Err("log template too long".into()); }
        let mut parts = Vec::new();
        let mut lit = String::new();
        let mut rest = src;
        while let Some(i) = rest.find(['{', '}']) {
            let (before, after) = rest.split_at(i);
            lit.push_str(before);
            if let Some(r) = after.strip_prefix("{{") { lit.push('{'); rest = r; continue; }
            if let Some(r) = after.strip_prefix("}}") { lit.push('}'); rest = r; continue; }
            if after.starts_with('}') { return Err("unmatched `}` in template".into()); }
            let end = after.find('}').ok_or("unterminated `{` in template")?;
            let hole = Program::compile(&after[1..end], site)?;
            if matches!(hole.ast, Ast::Str(_) | Ast::Int(_) | Ast::Bool(_)) {
                lit.push_str(&match &hole.ast { Ast::Str(s) => s.to_string(), Ast::Int(n) => n.to_string(), Ast::Bool(b) => b.to_string(), _ => unreachable!() });
            } else {
                if !lit.is_empty() { parts.push(Part::Lit(std::mem::take(&mut lit))); }
                parts.push(Part::Hole(hole));
            }
            rest = &after[end + 1..];
        }
        lit.push_str(rest);
        if !lit.is_empty() { parts.push(Part::Lit(lit)); }
        if parts.iter().filter(|p| matches!(p, Part::Hole(_))).count() > MAX_TEMPLATE_HOLES {
            return Err("too many template holes".into());
        }
        Ok(Self { parts })
    }

    pub fn render(&self, env: &Env<'_>) -> String {
        use fmt::Write;
        let mut out = String::new();
        for p in &self.parts {
            match p {
                Part::Lit(s) => out.push_str(s),
                Part::Hole(h) => { let _ = write!(out, "{}", h.eval_interpreted(env)); }
            }
        }
        out
    }
}

impl From<i64> for Value<'_> { fn from(n: i64) -> Self { Value::Int(n) } }
impl From<u64> for Value<'_> { fn from(n: u64) -> Self { Value::Int(n as i64) } }
impl From<u32> for Value<'_> { fn from(n: u32) -> Self { Value::Int(n as i64) } }
impl From<i32> for Value<'_> { fn from(n: i32) -> Self { Value::Int(n as i64) } }
impl From<bool> for Value<'_> { fn from(b: bool) -> Self { Value::Bool(b) } }
impl<'a> From<&'a str> for Value<'a> { fn from(s: &'a str) -> Self { Value::Str(s) } }
impl<'a> From<&'a String> for Value<'a> { fn from(s: &'a String) -> Self { Value::Str(s) } }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::{FieldDecl, SiteKind};

    fn site() -> SiteDecl {
        SiteDecl {
            ordinal: 3, semantic_id: "s3".into(), kind: SiteKind::ActorSend, symbol: "Pool.dispatch".into(),
            file: "pool.atto".into(), line: 10,
            fields: vec![
                FieldDecl { name: "attempt".into(), ty: FieldTy::Int },
                FieldDecl { name: "msg".into(), ty: FieldTy::Str },
                FieldDecl { name: "urgent".into(), ty: FieldTy::Bool },
            ],
        }
    }

    fn ctx() -> RequestCtx {
        RequestCtx { user: Some("alice".into()), tenant: Some("acme".into()), actor: Some("Worker".into()),
            actor_id: Some(7), tags: vec![("canary".into(), "1".into())], ..Default::default() }
    }

    fn both(src: &str, fields: &[Value]) -> Value<'static> {
        let s = site();
        let p = Program::compile(src, &s).unwrap();
        let c = ctx();
        let env = Env { fields, ctx: &c };
        let a = p.eval_interpreted(&env);
        let b = p.compile_tier().eval(&env);
        assert_eq!(a, b, "tier mismatch for `{src}`");
        match a { Value::Int(n) => Value::Int(n), Value::Bool(b) => Value::Bool(b), Value::Nil => Value::Nil, Value::Str(_) => Value::Nil }
    }

    #[test]
    fn evaluates_predicates() {
        let f = [Value::Int(3), Value::Str("Timeout(read)"), Value::Bool(true)];
        assert_eq!(both("attempt >= 3", &f), Value::Bool(true));
        assert_eq!(both("attempt == 3 && starts_with(msg, \"Timeout\")", &f), Value::Bool(true));
        assert_eq!(both("urgent && ctx.user == \"bob\"", &f), Value::Bool(false));
        assert_eq!(both("ctx.user == \"bob\" || ctx.tag.canary == \"1\"", &f), Value::Bool(true));
        assert_eq!(both("!(attempt < 0) && len(msg) == 13", &f), Value::Bool(true));
        assert_eq!(both("ctx.supervisor == \"x\"", &f), Value::Bool(false));
        assert_eq!(both("ctx.supervisor != \"x\"", &f), Value::Bool(true));
        assert_eq!(both("ctx.actor_id == 7 && attempt > -1", &f), Value::Bool(true));
        assert_eq!(both("contains(\"xxTimeout(read)yy\", msg)", &f), Value::Bool(true));
    }

    #[test]
    fn rejects_unknown_fields_and_type_errors() {
        let s = site();
        assert!(Program::compile("password == \"x\"", &s).unwrap_err().contains("readable fields"));
        assert!(Program::compile("attempt == \"3\"", &s).is_err());
        assert!(Program::compile("msg > 3", &s).is_err());
        assert!(Program::predicate("attempt", &s).is_err());
        assert!(Program::compile("ctx.password", &s).is_err());
        assert!(Program::compile("(((((((((((((((((((((((((attempt)))))))))))))))))))))))))", &s).is_err());
        assert!(Program::compile("attempt == 1 && ".repeat(200).trim_end_matches(" && "), &s).is_err());
    }

    #[test]
    fn verifier_rejects_handcrafted_bytecode() {
        let s = site();
        assert!(verify(&[Op::Field(9)], &s).is_err());
        assert!(verify(&[Op::Eq], &s).is_err());
        assert!(verify(&[Op::Bool(true), Op::AndJump(0)], &s).is_err()); // backward jump
        assert!(verify(&[Op::Bool(true), Op::AndJump(9)], &s).is_err()); // out of range
        assert!(verify(&[Op::Int(1), Op::Int(2)], &s).is_err()); // two results
        assert!(verify(&[Op::Bool(true), Op::AndJump(3), Op::Bool(true), Op::Bool(false)], &s).is_err()); // join mismatch
        assert!(verify(&[Op::Bool(true), Op::AndJump(3), Op::Bool(false)], &s).is_ok());
    }

    #[test]
    fn templates_render_declared_fields_only() {
        let s = site();
        let t = Template::compile("retry {attempt} for {ctx.user} ({msg}) {{literal}} {\"k\"}", &s).unwrap();
        let c = ctx();
        let f = [Value::Int(2), Value::Str("boom"), Value::Bool(false)];
        assert_eq!(t.render(&Env { fields: &f, ctx: &c }), "retry 2 for alice (boom) {literal} k");
        assert!(Template::compile("{secret}", &s).is_err());
        assert!(Template::compile("{attempt", &s).is_err());
    }

    /// Exhaustive-ish differential: random well-typed programs agree across tiers.
    #[test]
    fn tiers_agree_on_random_programs() {
        let s = site();
        let c = ctx();
        let mut rng = 0x1234_5678_9abc_def0u64;
        let mut next = move |n: u64| { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; rng % n };
        fn gen_bool(d: u32, r: &mut dyn FnMut(u64) -> u64) -> String {
            let ints = ["attempt", "3", "-1", "len(msg)", "0"];
            let strs = ["msg", "\"boom\"", "ctx.user", "ctx.tag.canary", "\"\""];
            if d == 0 || r(4) == 0 {
                return match r(5) {
                    0 => format!("{} {} {}", ints[r(5) as usize], ["==", "!=", "<", "<=", ">", ">="][r(6) as usize], ints[r(5) as usize]),
                    1 => format!("{} {} {}", strs[r(5) as usize], ["==", "!="][r(2) as usize], strs[r(5) as usize]),
                    2 => format!("{}({}, {})", ["contains", "starts_with", "ends_with"][r(3) as usize], strs[r(5) as usize], strs[r(5) as usize]),
                    3 => "urgent".into(),
                    _ => ["true", "false"][r(2) as usize].into(),
                };
            }
            match r(3) {
                0 => format!("({} && {})", gen_bool(d - 1, r), gen_bool(d - 1, r)),
                1 => format!("({} || {})", gen_bool(d - 1, r), gen_bool(d - 1, r)),
                _ => format!("!{}", gen_bool(d - 1, r)),
            }
        }
        let field_sets = [
            [Value::Int(3), Value::Str("boom"), Value::Bool(true)],
            [Value::Int(-1), Value::Str(""), Value::Bool(false)],
            [Value::Int(0), Value::Str("alice"), Value::Bool(true)],
        ];
        for _ in 0..3000 {
            let src = gen_bool(4, &mut next);
            let p = Program::compile(&src, &s).unwrap_or_else(|e| panic!("{src}: {e}"));
            let jit = p.compile_tier();
            for f in &field_sets {
                let env = Env { fields: f, ctx: &c };
                assert_eq!(p.eval_interpreted(&env), jit.eval(&env), "{src}");
            }
        }
    }
}
