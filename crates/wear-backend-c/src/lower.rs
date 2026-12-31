//! Functions of the IR to C.
//!
//! An expression becomes a [`Val`]: C code that has *not* been evaluated yet, plus what is known about
//! it. Statements it needs first (calls that may raise, temporaries that own a reference) are written
//! to the output while it is built. Values are only written to temporaries when C's freedom to choose
//! the evaluation order would be visible, or when an owned reference must be released later.
//!
//! Everything that owns a reference and has not been handed on yet is in `live`. Leaving a block, by
//! any way, releases what it owns. For raised errors this code is shared: every point of the program
//! that may raise jumps to a *pad*, one release per label, chained along the list of live values.

mod builtins;

use crate::bits::BitSet;
use crate::cursor::Cursors;
use crate::effects::{self, conflict, Effects, Sum, P, R, RL, W, WL};
use crate::ends::{self, Ends};
use crate::live::LastUse;
use crate::types::{field_name, ident, kind_name, Types};
use crate::walk::{self, Node};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;
use wear_ir::*;
use wear_syntax::source::{SourceMap, Span};

/// What the functions of one program share.
pub struct Unit<'a> {
    pub p: &'a Program,
    pub t: &'a Types<'a>,
    pub fx: &'a Effects<'a>,
    pub map: &'a SourceMap,
    pub debug: bool,
    pub portable: bool,
    pub wasm: bool,
    pub owned: Vec<BitSet>,
    pub cursors: Vec<Cursors>,
    pub last: Vec<LastUse>,
    pub lits: RefCell<Literals>,
}

/// Constant data, collected while functions are generated.
#[derive(Default)]
pub struct Literals {
    strings: HashMap<Rc<str>, usize>,
    pub out: String,
    arrays: usize,
}

impl Literals {
    /// Name of the string object with this text.
    pub fn string(&mut self, s: &Rc<str>) -> String {
        if let Some(n) = self.strings.get(s) {
            return format!("wr_s{n}");
        }
        let n = self.strings.len();
        self.strings.insert(s.clone(), n);
        let _ = writeln!(self.out, "WR_LIT(wr_s{n}, {}, {}, {});", s.len(), s.chars().count(), c_string(s));
        format!("wr_s{n}")
    }
}

/// C string literal for any text, including NUL characters.
pub fn c_string(s: &str) -> String {
    let mut out = String::from("\"");
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            // Two question marks could start a trigraph.
            b'?' => out.push_str("\\?"),
            0x20..=0x7e => out.push(b as char),
            _ => {
                let _ = write!(out, "\\{b:03o}");
            }
        }
        // Compilers limit the length of a single literal token, not of the joined text.
        if i % 2000 == 1999 {
            out.push_str("\"\n\"");
        }
    }
    out.push('"');
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Own {
    /// Not a reference.
    None,
    /// Someone else keeps it alive.
    Borrowed,
    /// Must be consumed exactly once.
    Owned,
}

#[derive(Clone, Debug)]
pub(crate) struct Val {
    pub code: String,
    pub ty: TypeId,
    own: Own,
    /// Can be used as an operand without parentheses and more than once.
    pub atom: bool,
    /// Effects of evaluating `code` (see `effects`).
    pub flags: u8,
    /// Owned value that is already in a variable and registered in `live`.
    temp: Option<u32>,
    /// Entries of `live` to release after the value was used.
    pub holds: Vec<u32>,
    /// Types of the slots a borrowed reference was read from; empty: nothing can end its life.
    slots: Vec<TypeId>,
    /// Owned locals that `code` refers to.
    uses: Vec<LocalId>,
    /// Static object, needs no counting.
    fixed: bool,
    /// The last use of this local; the reference can be moved out of it.
    movable: Option<LocalId>,
    depth: u16,
}

impl Val {
    pub fn new(ty: TypeId, code: impl Into<String>, flags: u8) -> Val {
        Val {
            code: code.into(),
            ty,
            own: Own::None,
            atom: false,
            flags,
            temp: None,
            holds: vec![],
            slots: vec![],
            uses: vec![],
            fixed: false,
            movable: None,
            depth: 0,
        }
    }
    fn atom(mut self) -> Val {
        self.atom = true;
        self
    }
    /// Code as an operand.
    pub fn op(&self) -> String {
        if self.atom { self.code.clone() } else { format!("({})", self.code) }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Any form; references are borrowed.
    Read,
    /// Like Read, but the code can be repeated without evaluating anything twice.
    Atom,
    /// References are owned by the consumer.
    Own,
}

/// What happens after the operands were evaluated and before they are used for the last time.
#[derive(Default)]
pub(crate) struct After<'s> {
    pub sum: Option<&'s Sum>,
    pub flags: u8,
    /// Local that the operation modifies in place.
    pub local: Option<LocalId>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// No references inside.
    Plain,
    Owned(u32),
    Borrowed,
    Boxed,
    /// Pointer to the caller's struct.
    Inout,
}

#[derive(Clone)]
struct LocalInfo {
    c: String,
    kind: Kind,
    /// Nesting depth of the C block that declares it.
    block: usize,
}

#[derive(Clone)]
struct Live {
    uid: u32,
    release: String,
    block: usize,
}

struct Pad {
    label: u32,
    parent: u32,
    release: String,
}

/// A variable with one character that never changes. The C code keeps the first byte of it in `byte`.
struct Char {
    name: String,
    byte: String,
    /// The text and the offset where a loop over the text found it.
    at: Option<(String, String)>,
}

#[derive(Default)]
struct CBlock {
    live: usize,
    chars: usize,
    pins: usize,
    pads: Vec<Pad>,
}

struct Handler {
    label: u32,
    live: usize,
    used: bool,
}

enum Ctx {
    Loop { id: u32, live: usize, breaks: bool, continues: bool },
    Finally { id: u32, live: usize, exits: Vec<Exit> },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Exit {
    Return,
    Break,
    Continue,
}

/// A place whose sub-expressions were evaluated; indices refer to their values.
pub(crate) enum Shape {
    Local(LocalId),
    Global(GlobalId, String),
    ClassField { obj: usize, owner: String, field: String },
    Member(Box<Shape>, String),
    Index { list: usize, index: usize, unchecked: bool, loc: String },
    Dict { dict: usize, key: usize, ty: TypeId, loc: String },
    /// Not a place: the value itself.
    Value(usize),
}

/// The variable itself, perhaps as an object of a base class.
fn is_local(e: &Expr, l: LocalId) -> bool {
    match &e.kind {
        ExprKind::Upcast(a) => is_local(a, l),
        ExprKind::Local(m) => *m == l,
        _ => false,
    }
}

/// The container, variable or value that the place is in.
fn shape_root(s: &Shape) -> &Shape {
    match s {
        Shape::Member(b, _) => shape_root(b),
        s => s,
    }
}

pub(crate) struct Lower<'a> {
    pub u: &'a Unit<'a>,
    pub f: &'a Func,
    last: &'a LastUse,
    cursors: &'a Cursors,
    ends: Ends,
    pub out: String,
    counter: u32,
    locals: Vec<Option<LocalInfo>>,
    live: Vec<Live>,
    blocks: Vec<CBlock>,
    pads: HashMap<(u32, u32), u32>,
    handlers: Vec<Handler>,
    ctxs: Vec<Ctx>,
    /// Locals that must not be moved because a borrowed value still refers to them.
    pins: Vec<LocalId>,
    chars: Vec<Char>,
    /// Fields of new objects that the next statements set for the first time.
    fresh: HashSet<(LocalId, u32)>,
    /// The current position cannot be reached.
    dead: bool,
    returning: bool,
    /// The object a constructor is making, and its mark `Types::made`.
    unmade: Option<(LocalId, String)>,
    line: (u32, usize),
}

pub fn func_name(p: &Program, id: FuncId) -> String {
    format!("f_{}", p.funcs[id.0 as usize].symbol)
}

/// Return type, name and parameters of the C function. `names` gives the parameter names.
pub fn signature(t: &Types, id: FuncId, names: &dyn Fn(usize) -> String) -> String {
    let f = &t.p.funcs[id.0 as usize];
    let mut params: Vec<String> = vec![];
    if f.is_closure {
        params.push("wr_closure *env".into());
    }
    for (i, l) in f.params.iter().enumerate() {
        let ty = f.locals[l.0 as usize].ty;
        params.push(if effects::is_inout(f, *l) { format!("{} *{}", t.c(ty), names(i)) } else { t.decl(ty, &names(i)) });
    }
    let params = if params.is_empty() { "void".to_string() } else { params.join(", ") };
    t.decl(f.ret, &format!("{}({params})", func_name(t.p, id)))
}

impl<'a> Unit<'a> {
    pub fn function(&self, id: FuncId) -> String {
        let f = &self.p.funcs[id.0 as usize];
        let mut l = Lower {
            u: self,
            f,
            last: &self.last[id.0 as usize],
            cursors: &self.cursors[id.0 as usize],
            ends: ends::ends(f),
            out: String::new(),
            counter: 0,
            locals: vec![None; f.locals.len()],
            live: vec![],
            blocks: vec![],
            pads: HashMap::new(),
            handlers: vec![],
            ctxs: vec![],
            pins: vec![],
            chars: vec![],
            fresh: HashSet::new(),
            dead: false,
            returning: false,
            unmade: None,
            line: (u32::MAX, 0),
        };
        l.run(id);
        l.out
    }

    pub fn loc(&self, span: Span) -> String {
        if (span.file.0 as usize) >= self.map.files.len() {
            return "0".into();
        }
        format!("WR_LOC({}, {})", span.file.0, self.line_of(span))
    }

    fn line_of(&self, span: Span) -> usize {
        let starts = &self.map.file(span.file).line_starts;
        starts.partition_point(|s| *s <= span.lo)
    }
}

impl<'a> Lower<'a> {
    // -------------------------------------------------------------- output

    pub fn line(&mut self, text: impl AsRef<str>) {
        for _ in 0..self.blocks.len().min(12) {
            self.out.push_str("  ");
        }
        self.out.push_str(text.as_ref());
        self.out.push('\n');
    }

    pub fn number(&mut self) -> u32 {
        self.counter += 1;
        self.counter
    }

    pub fn t(&self) -> &'a Types<'a> {
        self.u.t
    }

    pub fn loc(&self, span: Span) -> String {
        self.u.loc(span)
    }

    fn mark(&mut self, span: Span) {
        if !self.u.debug || span.file.0 as usize >= self.u.map.files.len() {
            return;
        }
        let at = (span.file.0, self.u.line_of(span));
        if at != self.line {
            self.line = at;
            let path = c_string(&self.u.map.file(span.file).path);
            let _ = writeln!(self.out, "#line {} {path}", at.1);
        }
    }

    // ----------------------------------------------------------- functions

    fn run(&mut self, id: FuncId) {
        let f = self.f;
        let names: Vec<String> = f.params.iter().map(|l| self.local_name(*l)).collect();
        // A parameter that needs a variable of its own gets it under the real name.
        let copied = |i: usize| {
            let l = &f.locals[f.params[i].0 as usize];
            let owned = self.u.owned[id.0 as usize].contains(i);
            l.boxed
                || l.mutated
                    && self.t().is_rc(l.ty)
                    && !owned
                    && !effects::is_inout(f, f.params[i])
                    && !self.cursors.contains(f.params[i])
        };
        let sig = signature(self.t(), id, &|i| if copied(i) { format!("p{i}") } else { names[i].clone() });
        let copied: Vec<bool> = (0..f.params.len()).map(copied).collect();
        let size = self.size_hint();
        self.mark(f.span);
        // A JavaScript engine starts wasm functions as slow baseline code and replaces them from one call to the
        // next, never in the middle of a loop. Inlined into `main`, a loop would stay slow forever.
        let hint = match self.has_loop() {
            true if self.u.wasm => "WR_HOT_NOINLINE ",
            _ if size < 60 => "inline ",
            _ => "",
        };
        let _ = writeln!(self.out, "static {hint}{sig} {{ /* {} */", f.name.replace("*/", "* /"));
        let root = self.number();
        self.handlers.push(Handler { label: root, live: 0, used: false });
        self.open();
        for (i, c) in f.captures.iter().enumerate() {
            let l = &f.locals[c.0 as usize];
            let name = self.local_name(*c);
            let decl = self.t().capture_decl(f, *c, &name);
            self.line(format!("{decl} = ((V_{} *)env)->c{i};", f.symbol));
            let kind = match (l.boxed, self.t().is_rc(l.ty)) {
                (true, _) => Kind::Boxed,
                (false, true) => Kind::Borrowed,
                (false, false) => Kind::Plain,
            };
            self.locals[c.0 as usize] = Some(LocalInfo { c: name, kind, block: 1 });
        }
        for (i, &p) in f.params.iter().enumerate() {
            let l = &f.locals[p.0 as usize];
            let owned = self.u.owned[id.0 as usize].contains(i);
            let (rc, name) = (self.t().is_rc(l.ty), names[i].clone());
            let kind = if effects::is_inout(f, p) {
                Kind::Inout
            } else if l.boxed {
                let value = if rc && !owned { format!("{}(p{i})", self.t().retain(l.ty)) } else { format!("p{i}") };
                self.new_box(p, l.ty, &value);
                continue;
            } else if !rc {
                Kind::Plain
            } else if owned {
                Kind::Owned(self.push_live(&name, l.ty))
            } else if copied[i] {
                let code = format!("{} = {}(p{i});", self.t().decl(l.ty, &name), self.t().retain(l.ty));
                self.line(code);
                Kind::Owned(self.push_live(&name, l.ty))
            } else {
                Kind::Borrowed
            };
            self.locals[p.0 as usize] = Some(LocalInfo { c: name, kind, block: 1 });
        }
        for p in &f.params {
            self.pins.extend(self.cursors.roots.get(p).into_iter().flatten());
        }
        self.stmts(&f.body);
        if !self.dead && f.ret != TypeTable::UNIT {
            // Sema proved that the end is not reached.
            self.line(format!("wr_panic(\"end of function reached\", {});", self.loc(f.span)));
            self.dead = true;
        }
        self.close();
        let handler = self.handlers.pop().unwrap();
        if handler.used {
            if !self.dead {
                self.out.push_str("  return;\n");
            }
            let zero = self.t().zero(f.ret);
            let _ = writeln!(self.out, "  u{root}: return{}{zero};", if zero.is_empty() { "" } else { " " });
        }
        self.out.push_str("}\n");
    }

    /// Rough size of the body in IR nodes; small functions are marked `inline`.
    fn size_hint(&self) -> usize {
        let mut n = 0;
        walk::each_expr(Node::Block(&self.f.body), &mut |_| n += 1);
        n
    }

    fn has_loop(&self) -> bool {
        let mut found = false;
        walk::each_stmt(Node::Block(&self.f.body), &mut |s| {
            found |= matches!(s.kind, StmtKind::Loop { .. } | StmtKind::ForRange { .. });
        });
        found
    }

    fn local_name(&self, l: LocalId) -> String {
        format!("{}_{}", ident(&self.f.locals[l.0 as usize].name), l.0)
    }

    fn new_box(&mut self, l: LocalId, ty: TypeId, value: &str) {
        let name = self.local_name(l);
        self.line(format!("B{0} *{name} = B{0}_new({value});", ty.0));
        self.push_release(format!("B{}_release({name});", ty.0));
        self.locals[l.0 as usize] = Some(LocalInfo { c: name, kind: Kind::Boxed, block: self.blocks.len() });
    }

    fn info(&self, l: LocalId) -> LocalInfo {
        // A local without a `Let` on this path cannot be read; the name keeps the output readable.
        self.locals[l.0 as usize].clone().unwrap_or_else(|| LocalInfo { c: self.local_name(l), kind: Kind::Plain, block: 0 })
    }

    // -------------------------------------------------------- live values

    fn push_release(&mut self, release: String) -> u32 {
        let uid = self.number();
        self.live.push(Live { uid, release, block: self.blocks.len() - 1 });
        uid
    }

    fn push_live(&mut self, name: &str, ty: TypeId) -> u32 {
        self.push_release(format!("{}({name});", self.t().release(ty)))
    }

    /// The value was handed on.
    fn forget(&mut self, uid: u32) {
        if let Some(i) = self.live.iter().rposition(|l| l.uid == uid) {
            self.live.remove(i);
        }
    }

    pub fn release_holds(&mut self, holds: &[u32]) {
        for uid in holds.iter().rev() {
            if let Some(i) = self.live.iter().rposition(|l| l.uid == *uid) {
                let l = self.live.remove(i);
                self.line(&l.release);
            }
        }
    }

    fn open(&mut self) {
        self.blocks.push(CBlock { live: self.live.len(), chars: self.chars.len(), pins: self.pins.len(), pads: vec![] });
    }

    /// Ends a C block: releases what it owns and places its pads.
    fn close(&mut self) {
        let base = self.blocks.last().unwrap().live;
        let vars = self.live.split_off(base);
        if !self.dead {
            for l in vars.iter().rev() {
                self.line(&l.release);
            }
        }
        let pads = std::mem::take(&mut self.blocks.last_mut().unwrap().pads);
        if !pads.is_empty() {
            let end = self.number();
            if !self.dead {
                self.line(format!("goto o{end};"));
            }
            // A pad is created after its parent; in reverse order most of them just fall through.
            for (i, pad) in pads.iter().enumerate().rev() {
                let next = i.checked_sub(1).map(|i| pads[i].label);
                let jump = if next == Some(pad.parent) { String::new() } else { format!(" goto u{};", pad.parent) };
                self.line(format!("u{}: {}{jump}", pad.label, pad.release));
            }
            if !self.dead {
                self.line(format!("o{end}:;"));
            }
        }
        let b = self.blocks.pop().unwrap();
        self.chars.truncate(b.chars);
        self.pins.truncate(b.pins);
    }

    /// Label that releases everything alive and then goes to the current error handler.
    fn pad(&mut self) -> u32 {
        let h = self.handlers.last_mut().unwrap();
        h.used = true;
        let (mut at, base) = (h.label, h.live);
        for i in base..self.live.len() {
            let Live { uid, block, .. } = self.live[i];
            at = match self.pads.get(&(at, uid)) {
                Some(l) => *l,
                None => {
                    let label = self.number();
                    self.pads.insert((at, uid), label);
                    let release = self.live[i].release.clone();
                    self.blocks[block].pads.push(Pad { label, parent: at, release });
                    label
                }
            };
        }
        at
    }

    pub fn check_raise(&mut self) {
        let pad = self.pad();
        self.line(format!("if (WR_UNLIKELY(wr_err != NULL)) goto u{pad};"));
    }

    // ------------------------------------------------------------- values

    fn temp(&mut self, ty: TypeId, code: &str) -> String {
        let name = format!("t{}", self.number());
        self.line(format!("{} = {code};", self.t().decl(ty, &name)));
        name
    }

    /// Evaluates the value now.
    pub fn spill(&mut self, v: Val) -> Val {
        if v.temp.is_some() {
            return v;
        }
        let name = self.temp(v.ty, &v.code);
        let mut r = Val::new(v.ty, name.clone(), 0).atom();
        r.own = v.own;
        match v.own {
            Own::Owned => {
                r.temp = Some(self.push_live(&name, v.ty));
                self.release_holds(&v.holds);
            }
            Own::None => self.release_holds(&v.holds),
            Own::Borrowed => {
                r.holds = v.holds;
                r.slots = v.slots;
                r.uses = v.uses;
                r.fixed = v.fixed;
            }
        }
        r
    }

    /// Makes the consumer the owner of the reference.
    pub fn own(&mut self, v: Val) -> Val {
        match v.own {
            Own::Borrowed if v.fixed => Val { own: Own::Owned, slots: vec![], movable: None, ..v },
            Own::Borrowed => {
                if let Some(l) = v.movable {
                    if let Some(v) = self.try_move(l, &v) {
                        return v;
                    }
                }
                let code = format!("{}({})", self.t().retain(v.ty), v.code);
                let v = Val { code, own: Own::Owned, atom: false, slots: vec![], movable: None, ..v };
                if v.holds.is_empty() { v } else { self.spill(v) }
            }
            _ if !v.holds.is_empty() => self.spill(v),
            _ => v,
        }
    }

    /// Moves the reference out of a local after its last use.
    fn try_move(&mut self, l: LocalId, v: &Val) -> Option<Val> {
        let info = self.info(l);
        let Kind::Owned(uid) = info.kind else { return None };
        let local = &self.f.locals[l.0 as usize];
        let seen = self.t().is_observable(local.ty) && !local.hidden;
        if self.pins.contains(&l) || !v.holds.is_empty() || (!self.returning && seen) {
            return None;
        }
        let mut r = Val::new(v.ty, v.code.clone(), v.flags);
        r.own = Own::Owned;
        r.atom = v.atom;
        if info.block == self.blocks.len() && !local.mutated {
            // Nothing after this point can see the variable.
            self.forget(uid);
            return Some(r);
        }
        let r = self.spill(r);
        self.line(format!("{} = {};", info.c, self.t().zero(local.ty)));
        Some(r)
    }

    /// Makes sure that somebody keeps the reference alive while it is used.
    pub fn read(&mut self, v: Val) -> Val {
        if v.own != Own::Owned || v.fixed {
            return v;
        }
        let v = self.spill(v);
        Val { own: Own::Borrowed, holds: vec![v.temp.unwrap()], temp: None, ..v }
    }

    pub fn atomize(&mut self, v: Val) -> Val {
        if v.atom { v } else { self.spill(v) }
    }

    /// Code of an owned value that is consumed by the next statement.
    pub fn take(&mut self, v: &Val) -> String {
        if let Some(uid) = v.temp {
            self.forget(uid);
        }
        v.code.clone()
    }

    /// A value computed from others.
    pub fn combine(&self, ty: TypeId, code: String, flags: u8, vals: &[Val]) -> Val {
        let mut r = Val::new(ty, code, flags);
        for v in vals {
            r.flags |= v.flags;
            r.holds.extend(&v.holds);
            r.uses.extend(&v.uses);
            r.depth = r.depth.max(v.depth + 1);
        }
        r
    }

    /// Marks a value as reference read from a slot of type `ty`.
    fn slot_value(&self, mut v: Val) -> Val {
        if self.t().is_rc(v.ty) {
            v.own = Own::Borrowed;
            v.slots = vec![v.ty];
        }
        v
    }

    /// Part of an immutable or inline value: as stable as the whole.
    fn part_of(&self, mut v: Val, whole: &Val) -> Val {
        if self.t().is_rc(v.ty) {
            v.own = Own::Borrowed;
            v.slots = if whole.slots.is_empty() { vec![] } else { vec![v.ty] };
        }
        v.fixed = false;
        v
    }

    fn flags(&self, e: &Expr) -> u8 {
        self.u.fx.flags(self.f, e)
    }

    /// Evaluates operands from left to right.
    pub fn seq(&mut self, items: &[(&'a Expr, Mode)], after: After) -> Vec<Val> {
        let pins = self.pins.len();
        let mut vals = Vec::with_capacity(items.len());
        // Flags of everything after each operand.
        let mut suffix = vec![after.flags; items.len()];
        for i in (1..items.len()).rev() {
            suffix[i - 1] = suffix[i] | self.flags(items[i].0);
        }
        for (i, &(e, mode)) in items.iter().enumerate() {
            let rest = &items[i + 1..];
            let later = suffix[i];
            let mut v = self.expr(e);
            v = if mode == Mode::Own { self.own(v) } else { self.read(v) };
            if v.own == Own::Borrowed && !v.fixed {
                let killed = |s: &Sum| v.slots.iter().any(|t| s.kills.contains(t.0 as usize));
                let danger = later & WL != 0 && (v.flags & RL != 0 || !v.uses.is_empty())
                    || after.local.is_some_and(|l| v.uses.contains(&l))
                    || !v.slots.is_empty()
                        && (after.sum.is_some_and(killed)
                            || later & W != 0 && rest.iter().any(|(e, _)| killed(&self.u.fx.expr_sum(self.f, e))));
                if danger {
                    v.movable = None;
                    v = self.own(v);
                    v = self.read(v);
                }
            }
            let pending = v.own == Own::Owned && v.temp.is_none() && !v.fixed;
            let clash = conflict(v.flags, later) || after.local.is_some() && v.flags & (RL | WL) != 0;
            if clash || pending && later & W != 0 || mode == Mode::Atom && !v.atom {
                v = self.spill(v);
            }
            self.pins.extend(&v.uses);
            vals.push(v);
        }
        self.pins.truncate(pins);
        vals
    }

    pub fn reads(&mut self, args: &'a [Expr]) -> Vec<Val> {
        let items: Vec<_> = args.iter().map(|a| (a, Mode::Read)).collect();
        self.seq(&items, After::default())
    }

    /// Result of a call: evaluated right away if something must happen after it.
    pub fn result(&mut self, ty: TypeId, code: String, flags: u8, raises: bool, vals: &[Val]) -> Val {
        let holds: Vec<u32> = vals.iter().flat_map(|v| v.holds.iter().copied()).collect();
        if ty == TypeTable::UNIT {
            self.line(format!("{code};"));
            if raises {
                self.check_raise();
            }
            self.release_holds(&holds);
            return Val::new(ty, "", 0);
        }
        let mut v = Val::new(ty, code, flags);
        v.flags |= vals.iter().fold(0, |f, v| f | v.flags);
        v.depth = vals.iter().map(|v| v.depth + 1).max().unwrap_or(0);
        v.atom = true;
        v.uses = vals.iter().flat_map(|v| v.uses.iter().copied()).collect();
        let rc = self.t().is_rc(ty);
        if rc {
            v.own = Own::Owned;
        }
        if !raises && holds.is_empty() {
            // The code must not be repeated.
            v.atom = false;
            return v;
        }
        let name = self.temp(ty, &v.code);
        if raises {
            self.check_raise();
        }
        let mut r = Val::new(ty, name.clone(), 0).atom();
        if rc {
            r.own = Own::Owned;
            r.temp = Some(self.push_live(&name, ty));
        }
        self.release_holds(&holds);
        r
    }

    // -------------------------------------------------------- expressions

    pub fn var(&self, l: LocalId) -> String {
        let info = self.info(l);
        match info.kind {
            Kind::Boxed => format!("{}->val", info.c),
            Kind::Inout => format!("(*{})", info.c),
            _ => info.c,
        }
    }

    pub fn expr(&mut self, e: &'a Expr) -> Val {
        let v = self.expr_inner(e);
        debug_assert!(v.own != Own::None || !self.t().is_rc(v.ty) || v.ty == TypeTable::UNIT, "{e:?}");
        // C compilers have a limit for brackets inside each other, or run out of stack.
        if v.depth > 40 { self.spill(v) } else { v }
    }

    fn expr_inner(&mut self, e: &'a Expr) -> Val {
        let ty = e.ty;
        let t = self.t();
        match &e.kind {
            ExprKind::Int(n) => Val::new(ty, int_literal(*n, t.get(ty)), 0).atom(),
            ExprKind::Float(x) => Val::new(ty, float_literal(*x, t.get(ty)), 0).atom(),
            ExprKind::Bool(b) => Val::new(ty, b.to_string(), 0).atom(),
            ExprKind::Str(s) => {
                let code = self.u.lits.borrow_mut().string(s);
                Val { own: Own::Borrowed, fixed: true, ..Val::new(ty, code, 0).atom() }
            }
            ExprKind::None => {
                let mut v = Val::new(ty, t.zero(ty), 0);
                v.atom = t.is_ptr(ty);
                if t.is_ptr(ty) {
                    // Typed, because it can end up in a conditional expression or a comparison.
                    v.code = format!("(({})NULL)", t.c(ty));
                }
                if t.is_rc(ty) {
                    v.own = Own::Borrowed;
                    v.fixed = true;
                }
                v
            }
            ExprKind::Some(a) => {
                let v = self.expr(a);
                if t.is_ptr(ty) {
                    return Val { ty, ..v };
                }
                let code = format!("({}){{true, {}}}", t.c(ty), v.code);
                Val { ty, code, atom: false, ..self.unregister(v) }
            }
            ExprKind::Local(l) => self.local(e, *l),
            ExprKind::Global(g) => {
                let global = &self.u.p.globals[g.0 as usize];
                let code = self.global(*g, &self.loc(e.span));
                let flags = R | if global.needs_check { P } else { 0 };
                self.slot_value(Val::new(ty, code, flags).atom())
            }
            ExprKind::FuncRef(f) => {
                let code = format!("(&Q_{})", self.u.p.funcs[f.0 as usize].symbol);
                Val { own: Own::Borrowed, fixed: true, ..Val::new(ty, code, 0).atom() }
            }
            ExprKind::CurrentClosure => Val { own: Own::Borrowed, ..Val::new(ty, "env", 0).atom() },
            ExprKind::Closure { func, captures } => self.closure(e, *func, captures),
            ExprKind::Unary(op, a) => self.unary(e, *op, a),
            ExprKind::Binary(op, a, b) => {
                let vals = self.seq(&[(a, Mode::Read), (b, Mode::Read)], After::default());
                let own = self.u.fx.arith_flags(*op, a.ty, b);
                let code = self.arith(*op, a.ty, &vals[0].op(), &vals[1].op(), &self.loc(e.span));
                self.combine(ty, code, own, &vals)
            }
            ExprKind::And(a, b) => self.logic(e, a, b, true),
            ExprKind::Or(a, b) => self.logic(e, a, b, false),
            ExprKind::Cond(c, a, b) => self.conditional(e, c, a, b),
            ExprKind::Block(stmts, value) => self.block_expr(e, stmts, value),
            ExprKind::Cast(a) => {
                let v = self.expr(a);
                let code = cast(t.get(a.ty), t.get(ty), &v);
                self.combine(ty, code, 0, &[v])
            }
            // All classes share one pointer type.
            ExprKind::Upcast(a) | ExprKind::Downcast(a) => Val { ty, ..self.expr(a) },
            ExprKind::IsInstance(a, c) => {
                let mut v = self.expr(a);
                v = self.read(v);
                let nullable = matches!(t.get(a.ty), Type::Optional(_));
                if nullable {
                    v = self.atomize(v);
                }
                let (lo, hi) = (t.cid[c.0 as usize], t.last[c.0 as usize]);
                let mut code = if lo == hi {
                    format!("{}->cid == {lo}u", v.op())
                } else {
                    format!("{}->cid - {lo}u <= {}u", v.op(), hi - lo)
                };
                if nullable {
                    code = format!("{} != NULL && {code}", v.op());
                }
                self.combine(ty, code, 0, &[v])
            }
            ExprKind::IsNone(a) => {
                let v = self.expr(a);
                let v = self.read(v);
                let code = if t.is_ptr(a.ty) { format!("{} == NULL", v.op()) } else { format!("!{}.has", v.op()) };
                self.combine(ty, code, 0, &[v])
            }
            ExprKind::Unwrap { expr, checked } => {
                let v = self.expr(expr);
                let v = self.unregister(v);
                let loc = self.loc(e.span);
                let code = match (t.is_ptr(ty), checked) {
                    (true, true) => format!("(({})wr_need({}, {loc}))", t.c(ty), v.code),
                    (true, false) => v.code.clone(),
                    (false, true) => format!("{}_need({}, {loc})", t.c(expr.ty), v.code),
                    (false, false) => format!("{}.val", v.op()),
                };
                let flags = v.flags | if *checked { P } else { 0 };
                Val { ty, code, flags, atom: v.atom && !*checked, depth: v.depth + 1, ..v }
            }
            ExprKind::Call(f, args) => self.call(e, *f, args),
            ExprKind::CallVirtual(s, args) => self.call_virtual(e, *s, args),
            ExprKind::CallClosure(callee, args) => {
                let sum = self.u.fx.closure_sum(args.len());
                let mut items = vec![(&**callee, Mode::Atom)];
                items.extend(args.iter().map(|a| (a, Mode::Read)));
                let vals = self.seq(&items, After { sum: Some(&sum), ..After::default() });
                let args: String = vals.iter().map(|v| v.code.clone()).collect::<Vec<_>>().join(", ");
                let code = format!("((F{}){}->fn)({args})", callee.ty.0, vals[0].op());
                let flags = self.u.fx.own_flags(self.f, e);
                self.result(ty, code, flags, self.u.p.any_closure_raises, &vals)
            }
            ExprKind::CallExtern(x, args) => self.call_extern(e, *x, args),
            ExprKind::Builtin(b, args) => self.builtin(e, *b, args),
            ExprKind::New(c) => {
                let name = format!("t{}", self.number());
                let symbol = &self.u.p.classes[c.0 as usize].symbol;
                self.line(format!("wr_obj *{name} = C_{symbol}_new();"));
                self.clear_fields(*c, &name, None);
                let uid = self.push_live(&name, ty);
                Val { own: Own::Owned, temp: Some(uid), ..Val::new(ty, name, 0).atom() }
            }
            ExprKind::StructLit(_, args) | ExprKind::TupleLit(args) => {
                let vals = self.owned_args(args);
                let codes: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
                let init = if codes.is_empty() { "0".into() } else { codes.join(", ") };
                self.literal(ty, format!("({}){{{init}}}", t.c(ty)), &vals)
            }
            ExprKind::EnumLit(id, variant, args) => {
                let en = &self.u.p.enums[id.0 as usize];
                if en.is_plain() {
                    return Val::new(ty, variant.to_string(), 0).atom();
                }
                if args.is_empty() {
                    let code = format!("(&E_{}_v{variant})", en.symbol);
                    return Val { own: Own::Borrowed, fixed: true, ..Val::new(ty, code, 0).atom() };
                }
                let vals = self.owned_args(args);
                let codes: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
                self.literal(ty, format!("E_{}_new{variant}({})", en.symbol, codes.join(", ")), &vals)
            }
            ExprKind::ListLit(items) => self.list_literal(e, items),
            ExprKind::SetLit(items) => self.table_literal(e, items.iter().map(|k| (k, None)).collect()),
            ExprKind::DictLit(pairs) => self.table_literal(e, pairs.iter().map(|(k, v)| (k, Some(v))).collect()),
            ExprKind::Field(base, i) => {
                let v = self.expr(base);
                let v = self.read(v);
                match t.get(base.ty) {
                    Type::Class(c) => {
                        let owner = t.field_owner(*c, *i as usize);
                        let field = &self.u.p.classes[c.0 as usize].fields[*i as usize];
                        let code = format!(
                            "((struct C_{} *){})->{}",
                            self.u.p.classes[owner.0 as usize].symbol,
                            v.op(),
                            field_name(*i as usize, &field.name)
                        );
                        let atom = v.atom;
                        let mut r = self.combine(ty, code, R, &[v]);
                        r.atom = atom;
                        self.slot_value(r)
                    }
                    Type::Struct(s) => {
                        let field = &self.u.p.structs[s.0 as usize].fields[*i as usize];
                        self.member(ty, v, &field_name(*i as usize, &field.name))
                    }
                    other => unreachable!("field of {other:?}"),
                }
            }
            ExprKind::TupleField(base, i) => {
                let v = self.expr(base);
                let v = self.read(v);
                self.member(ty, v, &format!("e{i}"))
            }
            ExprKind::EnumTag(a) => {
                let v = self.expr(a);
                let v = self.read(v);
                let code = if t.is_ptr(a.ty) { format!("(int64_t){}->tag", v.op()) } else { format!("(int64_t){}", v.op()) };
                self.combine(ty, code, 0, &[v])
            }
            ExprKind::EnumField(a, variant, i) => {
                let v = self.expr(a);
                let v = self.read(v);
                let Type::Enum(id) = t.get(a.ty) else { unreachable!() };
                let en = &self.u.p.enums[id.0 as usize];
                let field = &en.variants[*variant as usize].fields[*i as usize];
                let name = field_name(*i as usize, &field.name);
                let code = format!("((E_{}_{variant} *){})->{name}", en.symbol, v.op());
                let r = self.combine(ty, code, 0, std::slice::from_ref(&v));
                let mut r = self.part_of(r, &v);
                r.slots = v.slots; // the payload never changes, so it lives as long as the whole
                r.atom = v.atom;
                r
            }
            ExprKind::Index { list, index, unchecked } => {
                let vals = self.seq(&[(list, Mode::Atom), (index, Mode::Read)], After::default());
                let code = element(&vals[0].op(), &vals[1].op(), *unchecked, &self.loc(e.span));
                let r = self.combine(ty, code, if *unchecked { R } else { R | P }, &vals);
                let mut r = self.slot_value(r);
                r.atom = vals[1].flags & (P | W) == 0 && *unchecked;
                r
            }
            ExprKind::DictIndex(d, k) => {
                let vals = self.seq(&[(d, Mode::Atom), (k, Mode::Atom)], After::default());
                let code = self.dict_slot(d.ty, &vals[0].code, &vals[1].code, &self.loc(e.span));
                let r = self.combine(ty, code, R | P, &vals);
                self.slot_value(r)
            }
        }
    }

    /// An owned temporary becomes an ordinary pending value. Only for code that consumes it.
    fn unregister(&mut self, v: Val) -> Val {
        if let Some(uid) = v.temp {
            self.forget(uid);
        }
        Val { temp: None, ..v }
    }

    fn owned_args(&mut self, args: &'a [Expr]) -> Vec<Val> {
        let items: Vec<_> = args.iter().map(|a| (a, Mode::Own)).collect();
        self.seq(&items, After::default())
    }

    /// Value built from owned parts.
    fn literal(&mut self, ty: TypeId, code: String, vals: &[Val]) -> Val {
        let mut v = self.combine(ty, code, 0, vals);
        v.uses.clear();
        if self.t().is_rc(ty) {
            v.own = Own::Owned;
        }
        for val in vals {
            v.uses.extend(&val.uses);
        }
        v
    }

    fn member(&mut self, ty: TypeId, base: Val, name: &str) -> Val {
        let r = self.combine(ty, format!("{}.{name}", base.op()), 0, std::slice::from_ref(&base));
        let mut r = self.part_of(r, &base);
        r.atom = base.atom;
        r
    }

    fn local(&mut self, e: &Expr, l: LocalId) -> Val {
        let info = self.info(l);
        let mut v = Val::new(e.ty, self.var(l), effects::local_flags(self.f, l)).atom();
        let rc = self.t().is_rc(e.ty);
        match info.kind {
            Kind::Boxed | Kind::Inout => v = self.slot_value(v),
            Kind::Owned(_) if rc => {
                v.own = Own::Borrowed;
                v.uses = vec![l];
                if self.last.is_last(e) {
                    v.movable = Some(l);
                }
            }
            _ if rc => v.own = Own::Borrowed,
            _ => {}
        }
        v
    }

    /// Reads or names a global variable, checked if it has no natural zero value.
    fn global(&self, g: GlobalId, loc: &str) -> String {
        let global = &self.u.p.globals[g.0 as usize];
        let name = format!("G_{}", global.symbol);
        if !global.needs_check {
            return name;
        }
        let msg = c_string(&format!("global '{}' used before it was initialised", global.name));
        let c = self.t().c(global.ty);
        if self.t().is_ptr(global.ty) {
            format!("(({c})wr_need_global({name}, {msg}, {loc}))")
        } else {
            format!("(*({c} *)wr_need_global({name}_set ? &{name} : NULL, {msg}, {loc}))")
        }
    }

    fn closure(&mut self, e: &'a Expr, func: FuncId, captures: &[LocalId]) -> Val {
        let mut args = vec![];
        for (i, c) in captures.iter().enumerate() {
            let info = self.info(*c);
            if info.kind == Kind::Boxed {
                let ty = self.f.locals[c.0 as usize].ty;
                args.push(format!("B{}_retain({})", ty.0, info.c));
                continue;
            }
            let ty = self.f.locals[c.0 as usize].ty;
            let mut v = Val::new(ty, self.var(*c), 0).atom();
            if self.t().is_rc(ty) {
                v.own = Own::Borrowed;
                if matches!(info.kind, Kind::Owned(_)) && self.last.is_last_capture(e, i) {
                    v.movable = Some(*c);
                }
                v = self.own(v);
            }
            args.push(self.take(&v));
        }
        let code = format!("V_{}_new({})", self.u.p.funcs[func.0 as usize].symbol, args.join(", "));
        let mut v = Val::new(e.ty, code, R);
        v.own = Own::Owned;
        // Evaluated now: the captured variables may change before the value is used.
        self.spill(v)
    }

    fn unary(&mut self, e: &'a Expr, op: UnOp, a: &'a Expr) -> Val {
        let v = self.expr(a);
        let ty = self.t().get(a.ty);
        let (code, flags) = match (op, ty) {
            (UnOp::Not, _) => (format!("!{}", v.op()), 0),
            (UnOp::Neg, Type::Int(k)) if self.u.debug => {
                (format!("wr_neg_{}({}, {})", kind_name(*k), v.code, self.loc(e.span)), P)
            }
            (UnOp::Neg, Type::Int(k)) if self.u.portable => (wrapping(*k, "0", "-", &v.op()), 0),
            (UnOp::Neg, Type::Int(k)) => (narrow(*k, format!("-{}", v.op())), 0),
            (UnOp::Neg, _) => (format!("-{}", v.op()), 0),
            (UnOp::BitNot, Type::Int(k)) => (narrow(*k, format!("~{}", v.op())), 0),
            (UnOp::BitNot, _) => unreachable!("~ on {ty:?}"),
        };
        self.combine(e.ty, code, flags, &[v])
    }

    /// Code of a binary operation on primitive operands.
    pub fn arith(&self, op: BinOp, ty: TypeId, a: &str, b: &str, loc: &str) -> String {
        let sym = match op {
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::FloorDiv | BinOp::Mod | BinOp::Shl | BinOp::Shr => "",
        };
        let plain = format!("{a} {sym} {b}");
        if op.is_comparison() {
            return plain;
        }
        match self.t().get(ty) {
            Type::Int(k) => {
                if let (BinOp::FloorDiv | BinOp::Mod, Some(shift)) = (op, power_of_two(b)) {
                    // Shifting right rounds down, which is what the language wants and `/` does not do.
                    let code = if op == BinOp::Mod { format!("{a} & {}", (1u64 << shift) - 1) } else { format!("{a} >> {shift}") };
                    return format!("({})({code})", crate::types::c_int(*k));
                }
                let call = |name: &str| format!("wr_{name}_{}({a}, {b}, {loc})", kind_name(*k));
                match op {
                    BinOp::Add if self.u.debug => call("add"),
                    BinOp::Sub if self.u.debug => call("sub"),
                    BinOp::Mul if self.u.debug => call("mul"),
                    BinOp::FloorDiv => call("div"),
                    BinOp::Mod => call("mod"),
                    BinOp::Shl => call("shl"),
                    BinOp::Shr => call("shr"),
                    BinOp::Add | BinOp::Sub | BinOp::Mul if self.u.portable => wrapping(*k, a, sym, b),
                    _ => narrow(*k, plain),
                }
            }
            Type::Float(k) => {
                let code = match op {
                    BinOp::FloorDiv => format!("wr_fdiv_floor({a}, {b})"),
                    BinOp::Mod => format!("wr_fmod_floor({a}, {b})"),
                    _ => plain,
                };
                if *k == FloatKind::F32 { format!("(float)({code})") } else { code }
            }
            _ => plain,
        }
    }

    /// Condition of a branch, without anything left to release.
    fn condition(&mut self, e: &'a Expr) -> Val {
        let v = self.expr(e);
        if v.holds.is_empty() { v } else { self.spill(v) }
    }

    /// Runs `f` with an empty output buffer and an own C block, and returns what it wrote. The block
    /// is still open.
    fn detached<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> (String, T) {
        let saved = std::mem::take(&mut self.out);
        self.open();
        let r = f(self);
        (std::mem::replace(&mut self.out, saved), r)
    }

    /// Closes the block opened by [`Self::detached`] and appends its text, together with `result = value`.
    fn attach(&mut self, text: String, v: Val, result: Option<&str>) {
        self.out.push_str(&text);
        if self.dead {
            self.close();
            return;
        }
        if let Some(name) = result {
            let v = self.own(v);
            let code = self.take(&v);
            self.line(format!("{name} = {code};"));
        } else {
            self.discard(v);
        }
        self.close();
    }

    /// The block turned out to be empty.
    fn reattach(&mut self) {
        let b = self.blocks.pop().unwrap();
        debug_assert!(b.pads.is_empty() && self.live.len() == b.live);
        self.pins.truncate(b.pins);
    }

    fn logic(&mut self, e: &'a Expr, a: &'a Expr, b: &'a Expr, and: bool) -> Val {
        let mut first = self.condition(a);
        let pins = self.pins.len();
        self.pins.extend(&first.uses);
        let (text, second) = self.detached(|l| l.expr(b));
        self.pins.truncate(pins);
        if text.is_empty() && second.holds.is_empty() && !self.dead {
            self.reattach();
            let code = format!("{} {} {}", first.op(), if and { "&&" } else { "||" }, second.op());
            return self.combine(e.ty, code, 0, &[first, second]);
        }
        // `first` was built before the text of `second`, but is evaluated only now, in order.
        let name = format!("t{}", self.number());
        first.atom = true;
        self.blocks_line(format!("bool {name} = {};", first.code));
        self.blocks_line(format!("if ({}{name}) {{", if and { "" } else { "!" }));
        self.attach(text, second, Some(&name));
        self.line("}");
        self.dead = false;
        Val::new(e.ty, name, 0).atom()
    }

    /// Writes a line that belongs outside of the block that is currently detached.
    fn blocks_line(&mut self, text: String) {
        let block = self.blocks.pop().unwrap();
        self.line(text);
        self.blocks.push(block);
    }

    fn conditional(&mut self, e: &'a Expr, c: &'a Expr, a: &'a Expr, b: &'a Expr) -> Val {
        let cond = self.condition(c);
        let pins = self.pins.len();
        self.pins.extend(&cond.uses);
        let r = self.choose(e.ty, cond, &mut |l| l.expr(a), &mut |l| l.expr(b));
        self.pins.truncate(pins);
        r
    }

    fn choose(
        &mut self,
        ty: TypeId,
        cond: Val,
        a: &mut dyn FnMut(&mut Self) -> Val,
        b: &mut dyn FnMut(&mut Self) -> Val,
    ) -> Val {
        let unit = ty == TypeTable::UNIT;
        let simple = |text: &str, v: &Val, dead: bool| {
            text.is_empty() && v.holds.is_empty() && v.temp.is_none() && !dead && v.movable.is_none()
        };
        let was_dead = self.dead;
        let (text_a, va) = self.detached(a);
        let first_simple = !unit && simple(&text_a, &va, self.dead);
        let name = format!("t{}", self.number());
        // The branches must be closed one after the other, so the first one is finished now if it is
        // complex, and its text is kept aside.
        let mut done_a = String::new();
        if first_simple {
            self.reattach();
        } else {
            let saved = std::mem::take(&mut self.out);
            self.attach(text_a, va.clone(), (!unit).then_some(name.as_str()));
            done_a = std::mem::replace(&mut self.out, saved);
        }
        let dead_a = std::mem::replace(&mut self.dead, was_dead);
        let (text_b, vb) = self.detached(b);
        if first_simple && simple(&text_b, &vb, self.dead) {
            self.reattach();
            let (mut va, mut vb) = (va, vb);
            if va.own != vb.own && !(va.fixed && vb.fixed) {
                va = self.own(va);
                vb = self.own(vb);
            }
            let code = format!("{} ? {} : {}", cond.op(), va.op(), vb.op());
            let mut v = self.combine(ty, code, 0, &[cond, va.clone(), vb.clone()]);
            v.own = va.own;
            v.fixed = va.fixed && vb.fixed;
            v.slots = va.slots.iter().chain(&vb.slots).copied().collect();
            return v;
        }
        let rc = self.t().is_rc(ty);
        if !unit {
            let decl = self.t().decl(ty, &name);
            self.blocks_line(format!("{decl};"));
        }
        self.blocks_line(format!("if ({}) {{", cond.code));
        if first_simple {
            // Closed before; only its value is missing.
            self.blocks_line_nested(&va, &name);
        } else {
            self.out.push_str(&done_a);
        }
        self.blocks_line("} else {".into());
        self.attach(text_b, vb, (!unit).then_some(name.as_str()));
        self.line("}");
        self.dead = (dead_a && self.dead) || was_dead;
        let mut v = Val::new(ty, name.clone(), 0).atom();
        if rc {
            v.own = Own::Owned;
            v.temp = Some(self.push_live(&name, ty));
        }
        if unit {
            v.code.clear();
        }
        v
    }

    /// `name = value` for a value whose block was empty.
    fn blocks_line_nested(&mut self, v: &Val, name: &str) {
        let block = self.blocks.pop().unwrap();
        let v = self.own(v.clone());
        let code = self.take(&v);
        self.line(format!("  {name} = {code};"));
        self.blocks.push(block);
    }

    fn block_expr(&mut self, e: &'a Expr, stmts: &'a [Stmt], value: &'a Expr) -> Val {
        if stmts.is_empty() {
            return self.expr(value);
        }
        let unit = e.ty == TypeTable::UNIT;
        let name = format!("t{}", self.number());
        if !unit {
            let decl = self.t().decl(e.ty, &name);
            // Initialised, because the end of the block may be unreachable.
            self.line(format!("{decl} = {};", self.t().zero(e.ty)));
        }
        self.line("{");
        let (text, v) = self.detached(|l| {
            l.stmts(stmts);
            if l.dead { Val::new(TypeTable::UNIT, "", 0) } else { l.expr(value) }
        });
        self.attach(text, v, (!unit).then_some(name.as_str()));
        self.line("}");
        let mut v = Val::new(e.ty, if unit { String::new() } else { name.clone() }, 0).atom();
        if self.t().is_rc(e.ty) {
            v.own = Own::Owned;
            v.temp = Some(self.push_live(&name, e.ty));
        }
        v
    }

    // -------------------------------------------------------------- calls

    fn call(&mut self, e: &'a Expr, id: FuncId, args: &'a [Expr]) -> Val {
        let callee = &self.u.p.funcs[id.0 as usize];
        let name = func_name(self.u.p, id);
        let sum = &self.u.fx.sums[id.0 as usize];
        let flags = self.u.fx.own_flags(self.f, e);
        let mode = |i: usize| if self.u.owned[id.0 as usize].contains(i) { Mode::Own } else { Mode::Read };
        if !callee.self_inout {
            let items: Vec<_> = args.iter().enumerate().map(|(i, a)| (a, mode(i))).collect();
            let vals = self.seq(&items, After { sum: Some(sum), ..After::default() });
            let codes: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
            return self.result(e.ty, format!("{name}({})", codes.join(", ")), flags, callee.raises, &vals);
        }
        // The first argument is a place that the method updates.
        let mut items = vec![];
        let shape = self.shape(&args[0], &mut items);
        let subs = items.len();
        items.extend(args.iter().enumerate().skip(1).map(|(i, a)| (a, mode(i))));
        let local = effects::root_local(&args[0]);
        let pins = self.pins.len();
        self.pins.extend(local);
        let vals = self.seq(&items, After { sum: Some(sum), flags: 0, local });
        self.pins.truncate(pins);
        let container = self.moving_container(&args[0], sum);
        // Other arguments come before the bounds check of the place.
        let mut vals: Vec<Val> = vals;
        for v in vals.iter_mut().skip(subs) {
            if v.flags & (P | W) != 0 {
                *v = self.spill(v.clone());
            }
        }
        if !container {
            let place = self.lvalue(&shape, &vals);
            let mut codes = vec![address(&place)];
            codes.extend(vals[subs..].iter().map(|v| self.take(v)));
            return self.result(e.ty, format!("{name}({})", codes.join(", ")), flags, callee.raises, &vals);
        }
        // The callee can move or free the element while it holds a pointer to it, so it works on a
        // copy that is stored afterwards, if the element is still there and nobody replaced it.
        let ty = args[0].ty;
        let place = self.lvalue(&shape, &vals);
        let before = self.temp(ty, &place);
        let copy = self.temp(ty, &format!("{}({before})", self.t().retain(ty)));
        if let Shape::Index { list, index, .. } = shape_root(&shape) {
            // `xs[-1]` stays the same element when the list grows.
            let (l, i) = (vals[*list].op(), vals[*index].op());
            let index = *index;
            let fixed = self.temp(TypeTable::INT, &format!("{i} < 0 ? {i} + {l}->len : {i}"));
            vals[index].code = fixed;
        }
        let mut codes = vec![format!("&{copy}")];
        codes.extend(vals[subs..].iter().map(|v| self.take(v)));
        let code = format!("{name}({})", codes.join(", "));
        let result = if e.ty == TypeTable::UNIT {
            self.line(format!("{code};"));
            Val::new(e.ty, "", 0)
        } else {
            Val::new(e.ty, self.temp(e.ty, &code), 0).atom()
        };
        self.store_back(&shape, &vals, ty, &copy, &before);
        if callee.raises {
            self.check_raise();
        }
        let mut result = result;
        if self.t().is_rc(e.ty) {
            result.own = Own::Owned;
            result.temp = Some(self.push_live(&result.code.clone(), e.ty));
        }
        let holds: Vec<u32> = vals.iter().flat_map(|v| v.holds.iter().copied()).collect();
        self.release_holds(&holds);
        result
    }

    /// The place is inside a list or dict whose storage `sum` can move.
    fn moving_container(&self, place: &Expr, sum: &Sum) -> bool {
        match &place.kind {
            ExprKind::Index { list, .. } => sum.moves.contains(list.ty.0 as usize),
            ExprKind::DictIndex(d, _) => sum.moves.contains(d.ty.0 as usize),
            ExprKind::Field(b, _) if matches!(self.t().get(b.ty), Type::Struct(_)) => self.moving_container(b, sum),
            ExprKind::TupleField(b, _) => self.moving_container(b, sum),
            _ => false,
        }
    }

    fn store_back(&mut self, shape: &Shape, vals: &[Val], ty: TypeId, copy: &str, before: &str) {
        fn members(s: &Shape, path: &mut String) {
            if let Shape::Member(b, name) = s {
                members(b, path);
                let _ = write!(path, ".{name}");
            }
        }
        let mut path = String::new();
        members(shape, &mut path);
        let p = format!("t{}", self.number());
        let c = self.t().c(ty);
        let found = match shape_root(shape) {
            Shape::Index { list, index, .. } => {
                let (l, i) = (vals[*list].op(), vals[*index].op());
                format!("{i} < {l}->len ? &{l}->data[{i}]{path} : NULL")
            }
            Shape::Dict { dict, key, ty: dty, .. } => {
                let slot = format!("D{}_ptr({}, {})", dty.0, vals[*dict].code, vals[*key].code);
                if path.is_empty() { slot } else { format!("{slot} ? &{slot}->{} : NULL", &path[1..]) }
            }
            _ => unreachable!("only elements of containers are copied"),
        };
        self.line(format!("{c} *{p} = {found};"));
        self.line(format!("if ({p} && !({})) {p} = NULL;", self.t().same_bits(ty, &format!("(*{p})"), before)));
        let release = self.t().release(ty);
        if self.t().is_rc(ty) {
            let old = format!("t{}", self.number());
            self.line(format!("{c} {old} = {copy};"));
            self.line(format!("if ({p}) {{ {old} = *{p}; *{p} = {copy}; }}"));
            self.line(format!("{release}({old});"));
        } else {
            self.line(format!("if ({p}) *{p} = {copy};"));
        }
    }

    fn call_virtual(&mut self, e: &'a Expr, slot: SlotId, args: &'a [Expr]) -> Val {
        let s = &self.u.p.slots[slot.0 as usize];
        // The static type can be more precise than the class that introduced the method.
        let class = match self.t().get(args[0].ty) {
            Type::Class(c) => *c,
            _ => s.class,
        };
        let found = effects::implementations(self.t(), slot, class);
        let mut targets: Vec<FuncId> = found.iter().flatten().copied().collect();
        targets.sort();
        targets.dedup();
        let mut sum = Sum::default();
        let precise = !targets.is_empty() && targets.len() <= 8;
        if precise {
            for f in &targets {
                sum.union(&self.u.fx.sums[f.0 as usize]);
            }
        }
        let sum = if precise { sum } else { self.u.fx.slot_sum(slot) };
        let mut items: Vec<_> = args.iter().map(|a| (a, Mode::Read)).collect();
        items[0].1 = Mode::Atom;
        let vals = self.seq(&items, After { sum: Some(&sum), ..After::default() });
        let codes: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
        let list = codes.join(", ");
        let code = if let [only] = targets[..] {
            format!("{}({list})", func_name(self.u.p, only))
        } else {
            let first = self.t().cid[s.class.0 as usize];
            let index = if first == 0 { format!("{}->cid", vals[0].op()) } else { format!("{}->cid - {first}u", vals[0].op()) };
            format!("wr_vt{}[{index}]({list})", slot.0)
        };
        let flags = self.u.fx.own_flags(self.f, e);
        self.result(e.ty, code, flags, s.raises, &vals)
    }

    fn call_extern(&mut self, e: &'a Expr, id: ExternId, args: &'a [Expr]) -> Val {
        let x = &self.u.p.externs[id.0 as usize];
        let sum = self.u.fx.extern_sum();
        let items: Vec<_> = args.iter().map(|a| (a, Mode::Read)).collect();
        let vals = self.seq(&items, After { sum: Some(&sum), ..After::default() });
        let codes: Vec<String> = vals.iter().map(|v| v.code.clone()).collect();
        let code = format!("{}({})", crate::host::extern_name(x, id, self.u.wasm), codes.join(", "));
        self.result(e.ty, code, R | P | W, false, &vals)
    }

    // ----------------------------------------------------------- literals

    /// References of a new object start as NULL, except those that are stored first thing.
    fn clear_fields(&mut self, c: ClassId, name: &str, local: Option<LocalId>) {
        let class = &self.u.p.classes[c.0 as usize];
        let mut code = String::new();
        for (i, f) in class.fields.iter().enumerate() {
            if !self.t().is_rc(f.ty) || local.is_some_and(|l| self.fresh.contains(&(l, i as u32))) {
                continue;
            }
            let owner = &self.u.p.classes[self.t().field_owner(c, i).0 as usize].symbol;
            let _ = write!(
                code,
                "((struct C_{owner} *){name})->{} = {}; ",
                field_name(i, &f.name),
                self.t().zero(f.ty)
            );
        }
        if !code.is_empty() {
            self.line(code.trim_end());
        }
    }

    fn list_literal(&mut self, e: &'a Expr, items: &'a [Expr]) -> Val {
        let Type::List(elem) = *self.t().get(e.ty) else { unreachable!() };
        let l = format!("L{}", e.ty.0);
        let owned = |code: String| Val { own: Own::Owned, ..Val::new(e.ty, code, 0) };
        if items.is_empty() {
            return owned(format!("{l}_new(0)"));
        }
        if items.len() >= 4 {
            if let Some(consts) = items.iter().map(|x| self.constant(x)).collect::<Option<Vec<_>>>() {
                let c = self.t().c(elem);
                let mut lits = self.u.lits.borrow_mut();
                lits.arrays += 1;
                let n = lits.arrays;
                let body: Vec<String> = consts.chunks(16).map(|c| c.join(", ")).collect();
                let _ = writeln!(lits.out, "static {c} const wr_a{n}[] = {{\n{}\n}};", body.join(",\n"));
                return owned(format!("{l}_of(wr_a{n}, {})", items.len()));
            }
        }
        let list = self.spill(owned(format!("{l}_new({})", items.len())));
        let rc = self.t().is_rc(elem);
        for (i, x) in items.iter().enumerate() {
            let v = self.expr(x);
            let v = self.own(v);
            let code = self.take(&v);
            self.line(format!("{}->data[{i}] = {code};", list.code));
            // The length matters if a later element raises and the list is released half full.
            let raise_later = rc && items[i + 1..].iter().any(|x| self.flags(x) & W != 0);
            if i + 1 == items.len() || raise_later {
                self.line(format!("{}->len = {};", list.code, i + 1));
            }
        }
        list
    }

    /// Constant initialiser for static data.
    fn constant(&mut self, e: &Expr) -> Option<String> {
        match &e.kind {
            ExprKind::Int(n) => Some(int_literal(*n, self.t().get(e.ty))),
            ExprKind::Float(x) if x.is_finite() => Some(float_literal(*x, self.t().get(e.ty))),
            ExprKind::Bool(b) => Some(b.to_string()),
            ExprKind::Unary(UnOp::Neg, a) if matches!(a.kind, ExprKind::Int(_) | ExprKind::Float(_)) => {
                let n = self.constant(a)?;
                Some(format!("-{n}"))
            }
            ExprKind::Str(s) => Some(format!("(wr_str *)&{}_s", self.u.lits.borrow_mut().string(s))),
            ExprKind::EnumLit(id, v, args) if args.is_empty() => {
                let en = &self.u.p.enums[id.0 as usize];
                en.is_plain().then(|| v.to_string())
            }
            ExprKind::TupleLit(args) | ExprKind::StructLit(_, args) if !args.is_empty() => {
                let parts: Option<Vec<String>> = args.iter().map(|a| self.constant(a)).collect();
                Some(format!("{{{}}}", parts?.join(", ")))
            }
            _ => None,
        }
    }

    fn table_literal(&mut self, e: &'a Expr, items: Vec<(&'a Expr, Option<&'a Expr>)>) -> Val {
        let (key, prefix) = match self.t().get(e.ty) {
            Type::Dict(k, _) => (*k, "D"),
            Type::Set(k) => (*k, "H"),
            other => unreachable!("literal of {other:?}"),
        };
        let n = e.ty.0;
        let new = Val { own: Own::Owned, ..Val::new(e.ty, format!("{prefix}{n}_new()"), 0) };
        if items.is_empty() {
            return new;
        }
        let table = self.spill(new);
        if items.len() > 8 {
            self.line(format!("{prefix}{n}_resize({}, {});", table.code, items.len()));
        }
        let sum = self.u.fx.key_effects(key);
        for (k, v) in items {
            let mut ops = vec![(k, Mode::Read)];
            ops.extend(v.map(|v| (v, Mode::Own)));
            let vals = self.seq(&ops, After { sum: Some(&sum), ..After::default() });
            let codes: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
            let op = if v.is_some() { "set" } else { "add" };
            self.line(format!("{prefix}{n}_{op}({}, {});", table.code, codes.join(", ")));
            if self.u.fx.key_raises(key) {
                self.check_raise();
            }
            for v in &vals {
                self.release_holds(&v.holds);
            }
        }
        table
    }

    // ------------------------------------------------------------- places

    /// Splits a place into the expressions to evaluate first and the path from there.
    pub fn shape(&mut self, e: &'a Expr, subs: &mut Vec<(&'a Expr, Mode)>) -> Shape {
        let loc = self.loc(e.span);
        match &e.kind {
            ExprKind::Local(l) => Shape::Local(*l),
            ExprKind::Global(g) => Shape::Global(*g, loc),
            ExprKind::Field(base, i) => match self.t().get(base.ty) {
                Type::Class(c) => {
                    subs.push((base, Mode::Read));
                    let owner = self.t().field_owner(*c, *i as usize);
                    Shape::ClassField {
                        obj: subs.len() - 1,
                        owner: self.u.p.classes[owner.0 as usize].symbol.clone(),
                        field: field_name(*i as usize, &self.u.p.classes[c.0 as usize].fields[*i as usize].name),
                    }
                }
                Type::Struct(s) => {
                    let name = field_name(*i as usize, &self.u.p.structs[s.0 as usize].fields[*i as usize].name);
                    Shape::Member(Box::new(self.shape(base, subs)), name)
                }
                other => unreachable!("field of {other:?}"),
            },
            ExprKind::TupleField(base, i) => Shape::Member(Box::new(self.shape(base, subs)), format!("e{i}")),
            ExprKind::Index { list, index, unchecked } => {
                subs.push((list, Mode::Atom));
                subs.push((index, Mode::Atom));
                Shape::Index { list: subs.len() - 2, index: subs.len() - 1, unchecked: *unchecked, loc }
            }
            ExprKind::DictIndex(d, k) => {
                subs.push((d, Mode::Atom));
                subs.push((k, Mode::Atom));
                Shape::Dict { dict: subs.len() - 2, key: subs.len() - 1, ty: d.ty, loc }
            }
            _ => {
                subs.push((e, Mode::Atom));
                Shape::Value(subs.len() - 1)
            }
        }
    }

    /// The place as a C lvalue. Contains the bounds check.
    pub fn lvalue(&mut self, s: &Shape, vals: &[Val]) -> String {
        match s {
            Shape::Local(l) => self.var(*l),
            Shape::Global(g, loc) => self.global(*g, loc),
            Shape::ClassField { obj, owner, field } => format!("((struct C_{owner} *){})->{field}", vals[*obj].op()),
            Shape::Member(base, name) => format!("{}.{name}", self.lvalue(base, vals)),
            Shape::Index { list, index, unchecked, loc } => {
                element(&vals[*list].op(), &vals[*index].op(), *unchecked, loc)
            }
            Shape::Dict { dict, key, ty, loc } => {
                let slot = self.dict_slot(*ty, &vals[*dict].code, &vals[*key].code, loc);
                format!("({slot})")
            }
            Shape::Value(i) => vals[*i].op(),
        }
    }

    /// `*slot` of an existing entry; panics when the key is missing.
    fn dict_slot(&mut self, ty: TypeId, dict: &str, key: &str, loc: &str) -> String {
        let Type::Dict(k, v) = *self.t().get(ty) else { unreachable!() };
        if !self.u.fx.key_raises(k) {
            return format!("*D{}_at({dict}, {key}, {loc})", ty.0);
        }
        let p = format!("t{}", self.number());
        let (c, bad) = (self.t().c(v), self.t().key_fns(k).2);
        self.line(format!("{c} *{p} = D{}_ptr({dict}, {key});", ty.0));
        self.check_raise();
        self.line(format!("if (WR_UNLIKELY(!{p})) {bad}({key}, {loc});"));
        format!("*{p}")
    }

    // --------------------------------------------------------- statements

    fn stmts(&mut self, b: &'a [Stmt]) {
        for (i, s) in b.iter().enumerate() {
            if self.dead {
                break; // unreachable; nothing can jump into the middle of a block
            }
            self.mark(s.span);
            self.stmt(s, &b[i + 1..]);
            if !self.dead {
                self.end_hidden(s);
            }
        }
    }

    /// Releases the hidden variables that are not used after the statement.
    fn end_hidden(&mut self, s: &Stmt) {
        for l in self.ends.after(s) {
            if let (Kind::Owned(uid), false) = (self.info(l).kind, self.pins.contains(&l)) {
                self.release_holds(&[uid]);
            }
        }
    }

    /// `{ ... }` around the statements is written by the caller.
    fn scope(&mut self, b: &'a [Stmt]) {
        self.open();
        self.stmts(b);
        self.close();
    }

    /// Evaluates for the side effects only.
    fn discard(&mut self, v: Val) {
        if v.own == Own::Owned && !v.fixed {
            match v.temp {
                Some(uid) => self.release_holds(&[uid]),
                None => self.line(format!("{}({});", self.t().release(v.ty), v.code)),
            }
        } else if v.flags & (P | W) != 0 && !v.code.is_empty() {
            self.line(format!("(void)({});", v.code));
        }
        self.release_holds(&v.holds);
    }

    fn stmt(&mut self, s: &'a Stmt, rest: &'a [Stmt]) {
        match &s.kind {
            StmtKind::Let(l, value) => self.let_stmt(*l, value.as_ref(), rest),
            StmtKind::Assign(place, value) => self.assign(place, value),
            StmtKind::OpAssign(place, op, value) => self.op_assign(place, *op, value, s.span),
            StmtKind::StrAppend(place, value) => self.str_append(place, value),
            StmtKind::Expr(e) => {
                let v = self.expr(e);
                if !self.dead {
                    self.discard(v);
                }
            }
            StmtKind::If(c, a, b) => {
                let cond = self.condition(c);
                self.if_stmt(cond, a, b);
            }
            StmtKind::Loop { cond, body, step } => self.loop_stmt(cond, body, step),
            StmtKind::ForRange { var, start, end, step, body } => self.for_range(*var, start, end, *step, body),
            StmtKind::Break => self.exit(Exit::Break, None),
            StmtKind::Continue => self.exit(Exit::Continue, None),
            StmtKind::Return(value) => self.return_stmt(value.as_ref()),
            StmtKind::Raise(e) => {
                let v = self.expr(e);
                let v = self.own(v);
                let code = self.take(&v);
                self.line(format!("wr_err = {code};"));
                let pad = self.pad();
                self.line(format!("goto u{pad};"));
                self.dead = true;
            }
            StmtKind::Try { body, catches, finally } => match finally {
                Some(f) => self.try_finally(body, catches, f),
                None => self.try_catch(body, catches),
            },
            StmtKind::Print { parts, stderr } => self.print(parts, if *stderr { 2 } else { 1 }),
            StmtKind::Block(b) => {
                self.line("{");
                self.scope(b);
                self.line("}");
            }
        }
    }

    fn let_stmt(&mut self, l: LocalId, value: Option<&'a Expr>, rest: &'a [Stmt]) {
        let local = &self.f.locals[l.0 as usize];
        let (ty, name) = (local.ty, self.local_name(l));
        if ty == TypeTable::UNIT {
            if let Some(e) = value {
                let v = self.expr(e);
                self.discard(v);
            }
            return;
        }
        if !local.boxed {
            if let Some(Expr { kind: ExprKind::New(c), .. }) = value {
                return self.let_new(l, *c, rest);
            }
        }
        if let (false, false, Some(Expr { kind: ExprKind::Builtin(b, args), span, .. })) = (local.boxed, local.mutated, value) {
            if matches!(b, Builtin::StrOffChar | Builtin::StrIndex) {
                return self.let_char(l, *b, args, *span);
            }
        }
        let rc = self.t().is_rc(ty);
        if let Some(roots) = self.cursors.roots.get(&l) {
            self.pins.extend(roots); // the first value must not move them either
        }
        let v = match value {
            Some(e) => self.expr(e),
            None => Val { own: if rc { Own::Owned } else { Own::None }, fixed: true, ..Val::new(ty, self.t().zero(ty), 0) },
        };
        if self.dead {
            return;
        }
        if local.boxed {
            let v = self.own(v);
            let code = self.take(&v);
            self.new_box(l, ty, &code);
            return self.release_holds(&v.holds);
        }
        let decl = self.t().decl(ty, &name);
        let block = self.blocks.len();
        if !rc {
            self.line(format!("{decl} = {};", v.code));
            self.release_holds(&v.holds);
            self.locals[l.0 as usize] = Some(LocalInfo { c: name, kind: Kind::Plain, block });
            return;
        }
        if self.cursors.contains(l) {
            let v = self.read(v);
            self.line(format!("{decl} = {};", v.code));
            self.release_holds(&v.holds);
            self.locals[l.0 as usize] = Some(LocalInfo { c: name, kind: Kind::Borrowed, block });
            return;
        }
        // A variable that never changes can borrow, if what it was read from stays as it is for the
        // rest of the block.
        if v.own == Own::Borrowed && !local.mutated && v.holds.is_empty() && self.stable(&v, rest) {
            self.line(format!("{decl} = {};", v.code));
            self.pins.extend(&v.uses);
            self.locals[l.0 as usize] = Some(LocalInfo { c: name, kind: Kind::Borrowed, block });
            return;
        }
        let v = self.own(v);
        let code = self.take(&v);
        self.line(format!("{decl} = {code};"));
        let uid = self.push_live(&name, ty);
        self.release_holds(&v.holds);
        self.locals[l.0 as usize] = Some(LocalInfo { c: name, kind: Kind::Owned(uid), block });
    }

    /// `ch = text[i]` and the variable of `for ch in text`.
    fn let_char(&mut self, l: LocalId, b: Builtin, args: &'a [Expr], span: Span) {
        let name = self.local_name(l);
        let byte = format!("ch{}", l.0); // variables of the program have a `_`
        let vals = self.reads(args);
        if self.dead {
            return;
        }
        let (s, i) = (vals[0].op(), vals[1].op());
        let at = match b {
            Builtin::StrOffChar => {
                self.line(format!("unsigned char {byte} = WR_CHAR_AT({s}, {i});"));
                self.line(format!("wr_str *{name} = wr_str_char_at({s}, {i}, {byte});"));
                Some((s, i))
            }
            _ => {
                self.line(format!("wr_str *{name} = wr_str_index({s}, {i}, {});", self.loc(span)));
                self.line(format!("unsigned char {byte} = WR_CHAR_AT({name}, 0);"));
                None
            }
        };
        let uid = self.push_release(format!("wr_char_release({byte}, {name});"));
        for v in &vals {
            self.release_holds(&v.holds);
        }
        self.chars.push(Char { name: name.clone(), byte, at });
        self.locals[l.0 as usize] = Some(LocalInfo { c: name, kind: Kind::Owned(uid), block: self.blocks.len() });
    }

    /// The variable with the first byte of a character.
    fn char_byte(&self, name: &str) -> Option<&str> {
        self.chars.iter().rfind(|c| c.name == name).map(|c| c.byte.as_str())
    }

    /// Nothing in `rest` can end the life of the borrowed value.
    fn stable(&mut self, v: &Val, rest: &'a [Stmt]) -> bool {
        if v.fixed {
            return true;
        }
        if v.slots.iter().any(|t| self.u.fx.del_sum().kills.contains(t.0 as usize)) {
            return false;
        }
        let hidden = |l: LocalId| self.f.locals[l.0 as usize].hidden;
        let observable = self.t().is_observable(v.ty);
        if v.movable.is_some_and(|l| !self.pins.contains(&l) && (!observable || hidden(l))) {
            return false; // moving is as cheap and lets the new variable be moved on
        }
        if observable && v.uses.iter().any(|l| hidden(*l)) {
            return false; // the hidden variable must not outlive its last use
        }
        for s in rest {
            if !v.slots.is_empty() {
                let sum = self.u.fx.stmt_sum(self.f, s);
                if v.slots.iter().any(|t| sum.kills.contains(t.0 as usize)) {
                    return false;
                }
            }
            if v.uses.iter().any(|l| self.f.locals[l.0 as usize].mutated && assigns(self.u.p, s, *l)) {
                return false;
            }
        }
        true
    }

    /// `x = New(C)` followed by the first assignments to its fields.
    fn let_new(&mut self, l: LocalId, c: ClassId, rest: &'a [Stmt]) {
        let (ty, name) = (self.f.locals[l.0 as usize].ty, self.local_name(l));
        for s in rest {
            let (value, field) = match &s.kind {
                StmtKind::Assign(place, v) => match &place.kind {
                    ExprKind::Field(base, i) if matches!(base.kind, ExprKind::Local(b) if b == l) => (v, Some(*i)),
                    _ => break,
                },
                StmtKind::Let(_, Some(v)) => (v, None),
                _ => break,
            };
            if mentions(value, l) || self.raises(Node::Expr(value)) {
                break;
            }
            if let Some(i) = field {
                self.fresh.insert((l, i));
            }
        }
        let symbol = &self.u.p.classes[c.0 as usize].symbol;
        self.line(format!("wr_obj *{name} = C_{symbol}_new();"));
        self.clear_fields(c, &name, Some(l));
        // A constructor that can end with an error.
        if self.f.raises && matches!(rest.last(), Some(Stmt { kind: StmtKind::Return(Some(e)), .. }) if is_local(e, l)) {
            if let Some(made) = self.t().made(c, &name) {
                self.line(format!("{made} = false;"));
                self.unmade = Some((l, made));
            }
        }
        let uid = self.push_live(&name, ty);
        self.locals[l.0 as usize] = Some(LocalInfo { c: name, kind: Kind::Owned(uid), block: self.blocks.len() });
    }

    fn raises(&self, node: Node) -> bool {
        let p = self.u.p;
        let mut found = false;
        let mut check = |e: &Expr| {
            found |= match &e.kind {
                ExprKind::Call(f, _) => p.funcs[f.0 as usize].raises,
                ExprKind::CallVirtual(s, _) => p.slots[s.0 as usize].raises,
                ExprKind::CallClosure(..) => p.any_closure_raises,
                ExprKind::DictIndex(..) | ExprKind::DictLit(_) | ExprKind::SetLit(_) | ExprKind::Block(..) => true,
                ExprKind::Builtin(b, args) => args.first().is_some_and(|a| match p.types.get(a.ty) {
                    Type::Dict(k, _) | Type::Set(k) => self.u.fx.key_raises(*k),
                    _ => *b == Builtin::Panic,
                }),
                _ => false,
            }
        };
        walk::each_expr(node, &mut check);
        found
    }

    fn assign(&mut self, place: &'a Expr, value: &'a Expr) {
        // `s = s + x` is `s += x`, unless `x` changes `s`.
        if place.ty == TypeTable::STR {
            if let ExprKind::Builtin(Builtin::StrConcat, args) = &value.kind {
                let private = effects::is_private(self.t(), self.f, place);
                let same = args.len() > 1 && same_simple_place(place, &args[0]);
                if same && args[1..].iter().all(|a| self.flags(a) & if private { WL } else { W } == 0) {
                    let parts: Vec<&'a Expr> = args[1..].iter().collect();
                    return self.append(place, &parts);
                }
            }
        }
        let ty = place.ty;
        let rc = self.t().is_rc(ty);
        match &place.kind {
            ExprKind::Local(l) if !matches!(self.info(*l).kind, Kind::Boxed | Kind::Inout) => {
                let v = self.expr(value);
                if self.dead {
                    return;
                }
                let name = self.info(*l).c;
                if !rc {
                    self.line(format!("{name} = {};", v.code));
                    return self.release_holds(&v.holds);
                }
                if self.info(*l).kind == Kind::Borrowed {
                    let v = self.read(v); // a cursor
                    self.line(format!("{name} = {};", v.code));
                    return self.release_holds(&v.holds);
                }
                // The new value may be computed from the old one, so it must exist before the release.
                let v = self.own(v);
                let v = if v.fixed { v } else { self.spill(v) };
                let code = self.take(&v);
                self.line(format!("{}({name});", self.t().release(ty)));
                self.line(format!("{name} = {code};"));
            }
            ExprKind::DictIndex(d, k) => {
                let Type::Dict(key, _) = *self.t().get(d.ty) else { unreachable!() };
                let sum = self.u.fx.key_effects(key);
                let vals = self.seq(&[(d, Mode::Read), (k, Mode::Read), (value, Mode::Own)], After::default());
                let vals = self.protect(vals, &sum);
                let code = self.take(&vals[2]);
                self.line(format!("D{}_set({}, {}, {code});", d.ty.0, vals[0].code, vals[1].code));
                if self.u.fx.key_raises(key) {
                    self.check_raise();
                }
                for v in &vals {
                    self.release_holds(&v.holds);
                }
            }
            _ => {
                let mut items = vec![];
                let shape = self.shape(place, &mut items);
                items.push((value, Mode::Own));
                let mut vals = self.seq(&items, After::default());
                if self.dead {
                    return;
                }
                let v = vals.pop().unwrap();
                // The value comes before the bounds check of the place.
                let v = if v.flags & (P | W) != 0 { self.spill(v) } else { v };
                let target = self.lvalue(&shape, &vals);
                let target = match &place.kind {
                    // Checked globals are not lvalues; storing needs no check anyway.
                    ExprKind::Global(g) => format!("G_{}", self.u.p.globals[g.0 as usize].symbol),
                    _ => target,
                };
                let code = self.take(&v);
                let first = matches!(&place.kind, ExprKind::Field(base, i)
                    if matches!(base.kind, ExprKind::Local(l) if self.fresh.remove(&(l, *i))));
                if !rc || first {
                    self.line(format!("{target} = {code};"));
                } else {
                    let p = format!("t{}", self.number());
                    let old = format!("t{}", self.number());
                    let c = self.t().c(ty);
                    self.line(format!("{c} *{p} = {};", address(&target)));
                    self.line(format!("{} = *{p};", self.t().decl(ty, &old)));
                    self.line(format!("*{p} = {code};"));
                    self.line(format!("{}({old});", self.t().release(ty)));
                }
                if let ExprKind::Global(g) = &place.kind {
                    let g = &self.u.p.globals[g.0 as usize];
                    if g.needs_check && !self.t().is_ptr(g.ty) {
                        self.line(format!("G_{}_set = true;", g.symbol));
                    }
                }
                self.release_holds(&v.holds);
                for v in &vals {
                    self.release_holds(&v.holds);
                }
            }
        }
    }

    /// Retains borrowed values that `sum` could release. Only needed where an operation keeps using its
    /// operands after it gave up another reference.
    fn protect(&mut self, vals: Vec<Val>, sum: &Sum) -> Vec<Val> {
        vals.into_iter()
            .map(|v| {
                if v.own == Own::Borrowed && !v.fixed && v.slots.iter().any(|t| sum.kills.contains(t.0 as usize)) {
                    let v = self.own(Val { movable: None, ..v });
                    self.read(v)
                } else {
                    v
                }
            })
            .collect()
    }

    fn op_assign(&mut self, place: &'a Expr, op: BinOp, value: &'a Expr, span: Span) {
        let ty = place.ty;
        let loc = self.loc(span);
        let fl = self.flags(value);
        if let ExprKind::Local(l) = place.kind {
            if !matches!(self.info(l).kind, Kind::Boxed | Kind::Inout) {
                let mut name = self.var(l);
                if fl & WL != 0 {
                    name = self.temp(ty, &name);
                }
                let v = self.expr(value);
                let code = self.arith(op, ty, &name, &v.op(), &loc);
                self.line(format!("{} = {code};", self.var(l)));
                return self.release_holds(&v.holds);
            }
        }
        let mut items = vec![];
        let shape = self.shape(place, &mut items);
        let sum = if fl & W != 0 { self.u.fx.expr_sum(self.f, value) } else { Sum::default() };
        let vals = self.seq(&items, After { sum: Some(&sum), flags: fl, local: None });
        let holds: Vec<u32> = vals.iter().flat_map(|v| v.holds.iter().copied()).collect();
        let pins = self.pins.len();
        vals.iter().for_each(|v| self.pins.extend(&v.uses));
        let target = self.lvalue(&shape, &vals);
        if fl & W == 0 {
            // Nothing can move the element while the value is computed.
            let p = format!("t{}", self.number());
            self.line(format!("{} *{p} = {};", self.t().c(ty), address(&target)));
            let v = self.expr(value);
            let code = self.arith(op, ty, &format!("*{p}"), &v.op(), &loc);
            self.line(format!("*{p} = {code};"));
            self.release_holds(&v.holds);
        } else {
            let old = self.temp(ty, &target);
            let v = self.expr(value);
            let v = self.spill(v);
            let target = self.lvalue(&shape, &vals);
            let code = self.arith(op, ty, &old, &v.op(), &loc);
            self.line(format!("{target} = {code};"));
        }
        self.pins.truncate(pins);
        self.release_holds(&holds);
    }

    // ------------------------------------------------------- control flow

    fn if_stmt(&mut self, cond: Val, a: &'a [Stmt], b: &'a [Stmt]) {
        self.line(format!("if ({}) {{", cond.code));
        self.scope(a);
        let dead_a = std::mem::replace(&mut self.dead, false);
        // `elif` chains stay flat: compilers limit the nesting of blocks.
        if let [Stmt { kind: StmtKind::If(c, a2, b2), span }] = b {
            let (text, cond) = self.detached(|l| l.condition(c));
            if text.is_empty() {
                self.reattach();
                self.line("} else");
                self.if_stmt(cond, a2, b2);
                self.dead &= dead_a;
                return;
            }
            self.blocks_line("} else {".into());
            self.mark(*span);
            self.out.push_str(&text);
            self.if_stmt(cond, a2, b2);
            self.close();
            self.line("}");
            self.dead &= dead_a;
            return;
        }
        if !b.is_empty() {
            self.line("} else {");
            self.scope(b);
        }
        self.line("}");
        self.dead &= dead_a;
    }

    fn loop_stmt(&mut self, cond: &'a Expr, body: &'a [Stmt], step: &'a [Stmt]) {
        let forever = matches!(cond.kind, ExprKind::Bool(true));
        let id = self.number();
        let (text, c) = self.detached(|l| l.condition(cond));
        if text.is_empty() {
            let head = if forever { "for (;;) {".into() } else { format!("while ({}) {{", c.code) };
            self.blocks_line(head);
        } else {
            self.blocks_line("for (;;) {".into());
            self.out.push_str(&text);
            if !self.dead {
                self.line(format!("if (!{}) break;", c.op()));
            }
        }
        self.ctxs.push(Ctx::Loop { id, live: self.live.len(), breaks: false, continues: false });
        self.open();
        self.stmts(body);
        // The step may use the characters that the body declares before anything can jump there.
        let first = body.iter().map_while(|s| if let StmtKind::Let(l, _) = &s.kind { Some(self.local_name(*l)) } else { None });
        let first: HashSet<String> = first.collect();
        let mut chars = self.chars.split_off(self.blocks.last().unwrap().chars);
        self.close();
        let Some(Ctx::Loop { breaks, continues, .. }) = self.ctxs.pop() else { unreachable!() };
        if continues {
            self.line(format!("c{id}:;"));
            self.dead = false;
        }
        if !self.dead && !step.is_empty() {
            self.line("{");
            let n = self.chars.len();
            chars.retain(|c| first.contains(&c.name));
            self.chars.append(&mut chars);
            self.scope(step);
            self.chars.truncate(n);
            self.line("}");
        }
        self.close();
        self.line("}");
        if breaks {
            self.line(format!("b{id}:;"));
        }
        self.dead = forever && !breaks;
    }

    fn for_range(&mut self, var: LocalId, start: &'a Expr, end: &'a Expr, step: i64, body: &'a [Stmt]) {
        let vals = self.seq(&[(start, Mode::Read), (end, Mode::Read)], After::default());
        let [start, end] = [&vals[0], &vals[1]].map(|v| v.clone());
        // Evaluated once; a constant or a variable that never changes can be repeated.
        let end = if end.atom && end.flags == 0 { end } else { self.spill(end) };
        let start = if start.holds.is_empty() { start } else { self.spill(start) };
        let id = self.number();
        let local = &self.f.locals[var.0 as usize];
        let direct = !local.mutated && !local.boxed;
        let name = self.local_name(var);
        let i = if direct && step.abs() == 1 { name.clone() } else { format!("i{id}") };
        let (s, e) = (start.op(), end.op());
        let mut value = i.clone();
        match step {
            1 => self.line(format!("for (int64_t {i} = {s}; {i} < {e}; {i}++) {{")),
            -1 => self.line(format!("for (int64_t {i} = {s}; {i} > {e}; {i}--) {{")),
            _ => {
                // Counting the rounds first cannot overflow, and vectorises like any counted loop.
                let start = self.spill(start).code;
                let by = step.unsigned_abs();
                let (dist, more) = if step > 0 {
                    (format!("(uint64_t){e} - (uint64_t){start}"), format!("{start} < {e}"))
                } else {
                    (format!("(uint64_t){start} - (uint64_t){e}"), format!("{start} > {e}"))
                };
                self.line(format!("uint64_t n{id} = {more} ? ({dist} - 1) / {by}ull + 1 : 0;"));
                self.line(format!("for (uint64_t {i} = 0; {i} < n{id}; {i}++) {{"));
                value = format!("(int64_t)((uint64_t){start} {} {i} * {by}ull)", if step > 0 { "+" } else { "-" });
            }
        }
        self.ctxs.push(Ctx::Loop { id, live: self.live.len(), breaks: false, continues: false });
        self.open();
        if local.boxed {
            self.new_box(var, local.ty, &value);
        } else {
            if value != name {
                self.line(format!("int64_t {name} = {value};"));
            }
            self.locals[var.0 as usize] = Some(LocalInfo { c: name, kind: Kind::Plain, block: self.blocks.len() });
        }
        self.stmts(body);
        self.close();
        let Some(Ctx::Loop { breaks, continues, .. }) = self.ctxs.pop() else { unreachable!() };
        if continues {
            self.line(format!("  c{id}:;"));
        }
        self.line("}");
        if breaks {
            self.line(format!("b{id}:;"));
        }
        self.dead = false;
    }

    fn return_stmt(&mut self, value: Option<&'a Expr>) {
        let Some(e) = value else {
            return self.exit(Exit::Return, None);
        };
        if let Some((_, made)) = self.unmade.as_ref().filter(|u| is_local(e, u.0)) {
            self.line(format!("{made} = true;"));
        }
        self.returning = true;
        let v = self.expr(e);
        let v = self.own(v);
        self.returning = false;
        if self.dead {
            return;
        }
        if e.ty == TypeTable::UNIT {
            return self.exit(Exit::Return, None);
        }
        let through = self.ctxs.iter().any(|c| matches!(c, Ctx::Finally { .. }));
        let code = self.take(&v);
        if self.live.is_empty() && !through {
            self.line(format!("return {code};"));
            self.dead = true;
            return;
        }
        // Evaluate before the locals go away. Only variables of plain values survive that.
        let safe = v.atom
            && v.flags & !RL == 0
            && v.holds.is_empty()
            && (v.own == Own::Owned || v.uses.is_empty() && v.own == Own::None);
        let code = if safe { code } else { self.temp(e.ty, &code) };
        self.release_holds(&v.holds);
        self.exit(Exit::Return, Some(code));
    }

    /// Leaves the blocks up to the target of `exit`, through every `finally` on the way.
    fn exit(&mut self, exit: Exit, value: Option<String>) {
        for i in (0..self.ctxs.len()).rev() {
            match &mut self.ctxs[i] {
                Ctx::Loop { id, live, breaks, continues } => {
                    let (id, live) = (*id, *live);
                    match exit {
                        Exit::Return => continue,
                        Exit::Break => *breaks = true,
                        Exit::Continue => *continues = true,
                    }
                    self.release_down_to(live);
                    self.line(format!("goto {}{id};", if exit == Exit::Break { "b" } else { "c" }));
                    self.dead = true;
                    return;
                }
                Ctx::Finally { id, live, exits } => {
                    let (id, live) = (*id, *live);
                    if !exits.contains(&exit) {
                        exits.push(exit);
                    }
                    self.release_down_to(live);
                    if let Some(v) = value {
                        self.line(format!("r{id} = {v};"));
                    }
                    self.line(format!("k{id} = {}; goto y{id};", exit as u32 + 1));
                    self.dead = true;
                    return;
                }
            }
        }
        self.release_down_to(0);
        self.line(match value {
            Some(v) => format!("return {v};"),
            None => "return;".into(),
        });
        self.dead = true;
    }

    fn release_down_to(&mut self, base: usize) {
        for i in (base..self.live.len()).rev() {
            let release = self.live[i].release.clone();
            self.line(release);
        }
    }

    // ------------------------------------------------------------- errors

    fn try_catch(&mut self, body: &'a [Stmt], catches: &'a [Catch]) {
        let id = self.number();
        self.handlers.push(Handler { label: id, live: self.live.len(), used: false });
        self.line("{");
        self.scope(body);
        self.line("}");
        let handler = self.handlers.pop().unwrap();
        if !handler.used {
            return; // the body cannot raise
        }
        let mut reached = !self.dead;
        if !self.dead {
            self.line(format!("goto z{id};"));
        }
        self.line(format!("u{id}: {{"));
        self.open();
        self.line(format!("wr_obj *e{id} = wr_err; wr_err = NULL;"));
        let error = self.u.p.error_class;
        let mut all = false;
        for (i, c) in catches.iter().enumerate() {
            let (lo, hi) = (self.t().cid[c.class.0 as usize], self.t().last[c.class.0 as usize]);
            all = self.t().is_subclass(error, c.class);
            let head = if i == 0 { "" } else { "} else " };
            if all {
                self.line(format!("{head}{{"));
            } else {
                self.line(format!("{head}if (e{id}->cid - {lo}u <= {}u) {{", hi - lo));
            }
            self.dead = false;
            self.open();
            let release = format!("C_{}_release", self.u.p.classes[c.class.0 as usize].symbol);
            match c.var {
                Some(l) if self.f.locals[l.0 as usize].boxed => {
                    let ty = self.f.locals[l.0 as usize].ty;
                    self.new_box(l, ty, &format!("e{id}"));
                }
                Some(l) => {
                    let name = self.local_name(l);
                    self.line(format!("wr_obj *{name} = e{id};"));
                    let uid = self.push_release(format!("{release}({name});"));
                    let block = self.blocks.len();
                    self.locals[l.0 as usize] = Some(LocalInfo { c: name, kind: Kind::Owned(uid), block });
                }
                None => {
                    self.push_release(format!("{release}(e{id});"));
                }
            }
            self.stmts(&c.body);
            self.close();
            reached |= !self.dead;
            if all {
                break;
            }
        }
        if !all {
            self.line("} else {");
            let pad = self.pad();
            self.line(format!("wr_err = e{id}; goto u{pad};"));
        }
        self.line("}");
        self.dead = true; // every branch jumps or falls out of the statement
        self.close();
        self.line("}");
        if handler.used {
            self.line(format!("z{id}:;"));
        }
        self.dead = !reached;
    }

    /// One copy of the `finally` block; `k` remembers how it was entered and where to go on.
    fn try_finally(&mut self, body: &'a [Stmt], catches: &'a [Catch], finally: &'a [Stmt]) {
        let id = self.number();
        let ret = self.f.ret;
        let has_value = ret != TypeTable::UNIT;
        self.line("{");
        self.open();
        self.line(format!("int k{id} = 0; wr_obj *x{id} = NULL;"));
        if has_value {
            let decl = self.t().decl(ret, &format!("r{id}"));
            self.line(format!("{decl} = {};", self.t().zero(ret)));
        }
        let live = self.live.len();
        self.ctxs.push(Ctx::Finally { id, live, exits: vec![] });
        let label = self.number();
        self.handlers.push(Handler { label, live, used: false });
        if catches.is_empty() {
            self.line("{");
            self.scope(body);
            self.line("}");
        } else {
            self.try_catch(body, catches);
        }
        let handler = self.handlers.pop().unwrap();
        let Some(Ctx::Finally { exits, .. }) = self.ctxs.pop() else { unreachable!() };
        let normal = !self.dead;
        if handler.used {
            if normal {
                self.line(format!("goto y{id};"));
            }
            self.line(format!("u{label}: x{id} = wr_err; wr_err = NULL;"));
        }
        if !exits.is_empty() || handler.used && normal {
            self.line(format!("y{id}:;"));
        }
        self.dead = !normal && !handler.used && exits.is_empty();
        if !self.dead {
            // While the block runs, the pending error and result are ordinary owned values.
            let error = format!("C_{}_release(x{id});", self.u.p.classes[self.u.p.error_class.0 as usize].symbol);
            let base = self.live.len();
            self.push_release(error);
            if has_value && self.t().is_rc(ret) {
                self.push_live(&format!("r{id}"), ret);
            }
            self.line("{");
            self.scope(finally);
            self.line("}");
            self.live.truncate(base);
        }
        if !self.dead {
            if handler.used {
                let pad = self.pad();
                self.line(format!("if (x{id}) {{ wr_err = x{id}; goto u{pad}; }}"));
            }
            for exit in &exits {
                self.line(format!("if (k{id} == {}) {{", *exit as u32 + 1));
                let value = (*exit == Exit::Return && has_value).then(|| format!("r{id}"));
                self.exit(*exit, value);
                self.line("}");
                self.dead = false;
            }
            if !normal {
                self.line("__builtin_unreachable();");
                self.dead = true;
            }
        }
        self.close();
        self.line("}");
    }
}

/// `&place`, without `&*`.
pub(crate) fn address(place: &str) -> String {
    match place.strip_prefix("(*").and_then(|s| s.strip_suffix(')')) {
        Some(p) if !p.contains(['(', ')']) => p.to_string(),
        _ => format!("&{place}"),
    }
}

fn element(list: &str, index: &str, unchecked: bool, loc: &str) -> String {
    if unchecked { format!("{list}->data[{index}]") } else { format!("{list}->data[wr_idx({index}, {list}->len, {loc})]") }
}

/// Places that can be compared by their text: a local, a global, or fields of them.
fn same_simple_place(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Local(x), ExprKind::Local(y)) => x == y,
        (ExprKind::Global(x), ExprKind::Global(y)) => x == y,
        (ExprKind::Field(x, i), ExprKind::Field(y, j)) => i == j && same_simple_place(x, y),
        _ => false,
    }
}

fn mentions(e: &Expr, l: LocalId) -> bool {
    let mut found = false;
    walk::each_expr(Node::Expr(e), &mut |e| {
        found |= match &e.kind {
            ExprKind::Local(x) => *x == l,
            ExprKind::Closure { captures, .. } => captures.contains(&l),
            _ => false,
        }
    });
    found
}

/// The statement assigns the local, or modifies it in place.
fn assigns(p: &Program, s: &Stmt, l: LocalId) -> bool {
    let mut found = false;
    let mut check = |s: &Stmt| {
        if let StmtKind::Assign(place, _) | StmtKind::OpAssign(place, _, _) | StmtKind::StrAppend(place, _) = &s.kind {
            found |= effects::root_local(place) == Some(l);
        }
    };
    check(s);
    walk::stmt_children(s, &mut |n| walk::each_stmt(n, &mut check));
    walk::stmt_children(s, &mut |n| {
        walk::each_expr(n, &mut |e| {
            if let ExprKind::Call(f, args) = &e.kind {
                found |= p.funcs[f.0 as usize].self_inout && args.first().is_some_and(|a| effects::root_local(a) == Some(l));
            }
        })
    });
    found
}

/// Integer promotion computes narrow kinds in `int`; the result must wrap to the kind.
fn narrow(k: IntKind, code: String) -> String {
    match k {
        IntKind::I64 | IntKind::U64 | IntKind::I32 | IntKind::U32 => code,
        k => format!("({})({code})", crate::types::c_int(k)),
    }
}

/// `a sym b` without signed overflow, which C leaves undefined. Kinds below `int` are promoted to it.
fn wrapping(k: IntKind, a: &str, sym: &str, b: &str) -> String {
    let unsigned = if k.bits() == 64 { "uint64_t" } else { "uint32_t" };
    format!("({})(({unsigned}){a} {sym} ({unsigned}){b})", crate::types::c_int(k))
}

/// Exponent of an integer literal that is a power of two.
fn power_of_two(code: &str) -> Option<u32> {
    let n: u64 = code.trim_end_matches(['l', 'u']).parse().ok()?;
    n.is_power_of_two().then(|| n.trailing_zeros())
}

pub fn int_literal(n: i128, ty: &Type) -> String {
    match ty {
        Type::Int(IntKind::I64) if n == i64::MIN as i128 => "(-9223372036854775807ll - 1)".into(),
        Type::Int(IntKind::I64) if n < 0 => format!("({n}ll)"),
        Type::Int(IntKind::I64) => format!("{n}ll"),
        Type::Int(IntKind::U64) => format!("{n}ull"),
        Type::Int(IntKind::U32) => format!("{n}u"),
        Type::Int(IntKind::I32) if n == i32::MIN as i128 => "(-2147483647 - 1)".into(),
        _ if n < 0 => format!("({n})"),
        _ => n.to_string(),
    }
}

pub fn float_literal(x: f64, ty: &Type) -> String {
    let text = if x.is_nan() {
        "__builtin_nan(\"\")".to_string()
    } else if x.is_infinite() {
        if x > 0.0 { "__builtin_inf()".into() } else { "(-__builtin_inf())".into() }
    } else if x.is_sign_negative() {
        format!("({x:?})")
    } else {
        format!("{x:?}")
    };
    if matches!(ty, Type::Float(FloatKind::F32)) { format!("((float){text})") } else { text }
}

fn cast(from: &Type, to: &Type, v: &Val) -> String {
    match (from, to) {
        (_, Type::Bool) => format!("{} != 0", v.op()),
        (Type::Float(_), Type::Int(k)) => format!("wr_f2i_{}({})", kind_name(*k), v.code),
        (_, Type::Int(k)) => format!("({}){}", crate::types::c_int(*k), v.op()),
        (_, Type::Float(FloatKind::F32)) => format!("(float){}", v.op()),
        _ => format!("(double){}", v.op()),
    }
}
