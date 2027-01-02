//! One function: its variables, and who owns which reference at every point.
//!
//! Everything that owns a reference and has not been handed on yet is in `live`. Leaving a block, by any way,
//! releases what it owns. For raised errors this code is shared: every point of the program that may raise goes to
//! a *pad*, a cold block that releases one value and goes on to the pad of the value before it.

use super::emit::{zero, Emit};
use super::val::{Own, Regs, Val, Xs, X};
use super::{is_big, Unit};
use crate::layout::{Layout, CLOSURE_HEADER};
use crate::mir::{Class, Slot};
use crate::mir::*;
use crate::rt::Rt;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use wear_backend_c::cursor::Cursors;
use wear_backend_c::effects::{self, Sum, W, WL};
use wear_backend_c::ends::{self, Ends};
use wear_backend_c::live::LastUse;
use wear_ir::walk::{self, Node};
use wear_ir::*;
use wear_syntax::source::Span;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// References are borrowed.
    Read,
    /// References are owned by the consumer.
    Own,
}

/// What happens after the operands were evaluated and before they are used for the last time.
#[derive(Default)]
pub struct After<'s> {
    pub sum: Option<&'s Sum>,
    pub flags: u8,
    /// Local that the operation modifies in place.
    pub local: Option<LocalId>,
}

/// Where a variable is.
#[derive(Clone)]
pub enum Home {
    Regs(Xs),
    Slot(Slot),
    /// Pointer to the cell that closures share.
    Cell(V),
    /// Pointer to the caller's variable.
    Place(V),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// No references inside, or a cell.
    Plain,
    Owned(u32),
    Borrowed,
}

#[derive(Clone)]
pub struct LocalInfo {
    pub home: Home,
    pub kind: Kind,
    /// Number of scopes around the declaration.
    pub scope: usize,
}

/// Something that must be released.
#[derive(Clone)]
pub enum Held {
    /// `null`: the references may have been moved away.
    Value { ty: TypeId, x: Xs, null: bool },
    Slot(TypeId, Slot),
    Cell(TypeId, V),
    /// One character of a text with its first byte: those of ASCII are never freed.
    Char { byte: V, s: V },
    /// An error of any class, or null.
    Error(V),
}

#[derive(Clone)]
pub struct Live {
    pub uid: u32,
    pub what: Held,
}

/// A variable with one character that never changes. `byte` is the first byte of it.
#[derive(Clone)]
pub struct Char {
    pub local: LocalId,
    pub byte: V,
    /// The text and the offset where a loop over the text found it.
    pub at: Option<(X, X)>,
}

struct Scope {
    live: usize,
    chars: usize,
    pins: usize,
}

pub struct Handler {
    pub block: B,
    pub live: usize,
    pub used: bool,
}

pub enum Ctx {
    Loop { brk: B, cont: B, live: usize, breaks: bool, continues: bool },
    Finally { entry: B, how: V, result: Vec<V>, live: usize, exits: Vec<Exit> },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Return,
    Break,
    Continue,
}

pub struct Lower<'a> {
    pub u: &'a Unit<'a>,
    pub f: &'a Func,
    pub o: Emit<'a>,
    pub last: &'a LastUse,
    pub cursors: &'a Cursors,
    pub ends: Ends,
    counter: u32,
    pub locals: Vec<Option<LocalInfo>>,
    /// Locals whose address is passed to methods that change them.
    addressed: Vec<bool>,
    pub live: Vec<Live>,
    scopes: Vec<Scope>,
    pads: HashMap<(B, u32), B>,
    pub handlers: Vec<Handler>,
    pub ctxs: Vec<Ctx>,
    /// Locals that must not be moved because a borrowed value still refers to them.
    pub pins: Vec<LocalId>,
    pub chars: Vec<Char>,
    /// Fields of new objects that the next statements set for the first time.
    pub fresh: HashSet<(LocalId, u32)>,
    /// The current position cannot be reached.
    pub dead: bool,
    pub returning: bool,
    /// The next call is the last thing the function does.
    pub tail: bool,
    /// What statements do, see [`Effects::stmt_sum`](wear_backend_c::effects::Effects::stmt_sum).
    pub sums: HashMap<*const Stmt, Rc<Sum>>,
    /// The object a constructor is making, and the offset of the mark that it is complete.
    pub unmade: Option<(LocalId, u32)>,
    /// Where a big result goes.
    pub result: Option<V>,
    /// The function value that is running.
    pub env: Option<V>,
}

impl<'a> Unit<'a> {
    pub fn function(&'a self, id: FuncId) -> Fun {
        let f = &self.p.funcs[id.0 as usize];
        let mut l = Lower {
            u: self,
            f,
            o: Emit::new(self, f.name.clone()),
            last: &self.last[id.0 as usize],
            cursors: &self.cursors[id.0 as usize],
            ends: ends::ends(f),
            counter: 0,
            locals: vec![None; f.locals.len()],
            addressed: vec![],
            live: vec![],
            scopes: vec![],
            pads: HashMap::new(),
            handlers: vec![],
            ctxs: vec![],
            pins: vec![],
            chars: vec![],
            fresh: HashSet::new(),
            dead: false,
            returning: false,
            tail: false,
            sums: HashMap::new(),
            unmade: None,
            result: None,
            env: None,
        };
        l.run(id);
        l.o.b.finish()
    }

    pub fn is_big(&self, ret: TypeId) -> bool {
        is_big(self, ret)
    }
}

impl<'a> Lower<'a> {
    pub fn number(&mut self) -> u32 {
        self.counter += 1;
        self.counter
    }

    pub fn layout(&self, t: TypeId) -> Rc<Layout> {
        self.u.lay.of(t)
    }

    pub fn loc(&self, span: Span) -> u32 {
        self.u.loc(span)
    }

    pub fn is_rc(&self, t: TypeId) -> bool {
        self.u.t.is_rc(t)
    }

    pub fn ty(&self, t: TypeId) -> &'a Type {
        self.u.p.types.get(t)
    }

    pub fn local_type(&self, l: LocalId) -> TypeId {
        self.f.locals[l.0 as usize].ty
    }

    // ----------------------------------------------------------- functions

    fn run(&mut self, id: FuncId) {
        let f = self.f;
        self.find_addressed();
        if self.u.is_big(f.ret) {
            self.result = Some(self.o.b.param(Class::Int));
        }
        if f.is_closure {
            self.env = Some(self.o.b.param(Class::Int));
        }
        let params: Vec<Xs> = f
            .params
            .iter()
            .map(|p| {
                if effects::is_inout(f, *p) {
                    return Xs::one(X::V(self.o.b.param(Class::Int)));
                }
                let l = self.layout(self.local_type(*p));
                let regs: Vec<V> = l.leaves.iter().map(|l| self.o.b.leaf(l)).collect();
                self.o.b.f.params.extend(&regs);
                regs.into_iter().map(X::V).collect()
            })
            .collect();
        let root = self.o.b.cold_block();
        self.handlers.push(Handler { block: root, live: 0, used: false });
        self.open();
        if let Some(env) = self.env {
            self.captures(env);
        }
        for (i, (&p, x)) in f.params.iter().zip(params).enumerate() {
            let owned = self.u.owned[id.0 as usize].contains(i);
            self.parameter(p, x, owned);
        }
        for p in &f.params {
            self.pins.extend(self.cursors.roots.get(p).into_iter().flatten());
        }
        self.stmts(&f.body);
        if !self.dead && f.ret != TypeTable::UNIT {
            // Sema proved that the end is not reached.
            self.panic("end of function reached", self.loc(f.span));
        }
        self.close();
        let handler = self.handlers.pop().unwrap();
        if !self.dead {
            self.o.b.term(Term::Ret(vec![]));
        }
        if handler.used {
            self.o.b.begin(root);
            let zeros = if self.result.is_some() { vec![] } else { self.zeros(f.ret) };
            self.o.b.term(Term::Ret(zeros));
        }
    }

    fn zeros(&mut self, t: TypeId) -> Vec<V> {
        let l = self.layout(t);
        l.leaves.iter().map(|l| self.o.reg(zero(l.kind))).collect()
    }

    /// A method that changes its struct gets the address of the variable.
    fn find_addressed(&mut self) {
        self.addressed = vec![false; self.f.locals.len()];
        let (funcs, types) = (&self.u.p.funcs, &self.u.p.types);
        if !self.f.locals.iter().any(|l| matches!(self.u.p.types.get(l.ty), Type::Struct(_) | Type::Tuple(_))) {
            return;
        }
        let addressed = &mut self.addressed;
        walk::each_expr(Node::Block(&self.f.body), &mut |e| {
            if let ExprKind::Call(g, args) = &e.kind {
                if funcs[g.0 as usize].self_inout {
                    if let Some(l) = args.first().and_then(|a| place_root(types, a)) {
                        addressed[l.0 as usize] = true;
                    }
                }
            }
        });
    }

    fn captures(&mut self, env: V) {
        let f = self.f;
        let object = self.u.lay.closure(f);
        debug_assert!(object.fields.iter().all(|o| *o >= CLOSURE_HEADER));
        for (c, off) in f.captures.iter().zip(&object.fields) {
            let l = &f.locals[c.0 as usize];
            let a = Addr::v(env, *off as i32);
            let (home, kind) = if l.boxed {
                (Home::Cell(self.o.b.load(crate::mir::Kind::I64, a, Mem::Const)), Kind::Plain)
            } else {
                let lay = self.layout(l.ty);
                let x = self.o.load(&lay, a, Mem::Const);
                let kind = if self.is_rc(l.ty) { Kind::Borrowed } else { Kind::Plain };
                (self.home_for(*c, &lay, x), kind)
            };
            self.locals[c.0 as usize] = Some(LocalInfo { home, kind, scope: 1 });
        }
    }

    /// Registers that hold a value become a variable.
    fn home_for(&mut self, l: LocalId, lay: &Layout, x: Xs) -> Home {
        if !self.addressed[l.0 as usize] {
            return Home::Regs(x);
        }
        let slot = self.o.b.slot(lay.size, 8);
        self.o.store(lay, Addr::slot(slot, 0), &x, Mem::Slot);
        Home::Slot(slot)
    }

    fn parameter(&mut self, p: LocalId, x: Xs, owned: bool) {
        let l = &self.f.locals[p.0 as usize];
        let lay = self.layout(l.ty);
        let rc = self.is_rc(l.ty);
        if effects::is_inout(self.f, p) {
            let X::V(v) = x[0] else { unreachable!() };
            self.locals[p.0 as usize] = Some(LocalInfo { home: Home::Place(v), kind: Kind::Plain, scope: 1 });
            return;
        }
        if l.boxed {
            if rc && !owned {
                self.o.retain(&lay, &x);
            }
            return self.new_cell(p, &x);
        }
        let kind = if !rc {
            Kind::Plain
        } else if owned || l.mutated && !self.cursors.contains(p) {
            if !owned {
                self.o.retain(&lay, &x);
            }
            return self.own_variable(p, x);
        } else {
            Kind::Borrowed
        };
        let home = self.home_for(p, &lay, x);
        self.locals[p.0 as usize] = Some(LocalInfo { home, kind, scope: 1 });
    }

    /// The registers, which nobody else uses, become a variable that owns its references.
    pub fn own_variable(&mut self, l: LocalId, x: Xs) {
        let ty = self.local_type(l);
        let lay = self.layout(ty);
        let home = self.home_for(l, &lay, x);
        let what = match &home {
            Home::Slot(s) => Held::Slot(ty, *s),
            Home::Regs(x) => {
                // Assigning `none` to a variable of a class only lets go of the object.
                let null = self.last.may_move(l) || self.f.locals[l.0 as usize].mutated;
                Held::Value { ty, x: x.clone(), null }
            }
            _ => unreachable!("variables own what is in registers or in the frame"),
        };
        let uid = self.push(what);
        self.set_home(l, home, Kind::Owned(uid));
    }

    /// A variable without counted references, or one that does not count them.
    pub fn plain_variable(&mut self, l: LocalId, x: Xs, kind: Kind) {
        let lay = self.layout(self.local_type(l));
        let home = self.home_for(l, &lay, x);
        self.set_home(l, home, kind);
    }

    pub fn set_home(&mut self, l: LocalId, home: Home, kind: Kind) {
        self.locals[l.0 as usize] = Some(LocalInfo { home, kind, scope: self.scopes.len() });
    }

    /// The variable lives in a cell of its own; takes the value.
    pub fn new_cell(&mut self, l: LocalId, x: &[X]) {
        let ty = self.local_type(l);
        let (size, at) = self.u.lay.cell(ty);
        let lay = self.layout(ty);
        let p = self.o.alloc(size);
        self.o.b.store(crate::mir::Kind::U32, Addr::v(p, 0), Opnd::I(1), Mem::Boxed);
        self.o.store(&lay, Addr::v(p, at as i32), x, Mem::Boxed);
        self.push(Held::Cell(ty, p));
        self.set_home(l, Home::Cell(p), Kind::Plain);
    }

    pub fn info(&self, l: LocalId) -> LocalInfo {
        // A local without a `Let` on this path cannot be read.
        self.locals[l.0 as usize].clone().unwrap_or_else(|| {
            let lay = self.layout(self.local_type(l));
            LocalInfo { home: Home::Regs(lay.leaves.iter().map(|l| zero(l.kind)).collect()), kind: Kind::Plain, scope: 0 }
        })
    }

    pub fn kind_of(&self, l: LocalId) -> Kind {
        self.locals[l.0 as usize].as_ref().map_or(Kind::Plain, |i| i.kind)
    }

    // -------------------------------------------------------- live values

    pub fn push(&mut self, what: Held) -> u32 {
        let uid = self.number();
        self.live.push(Live { uid, what });
        uid
    }

    /// The value was handed on.
    pub fn forget(&mut self, uid: u32) {
        if let Some(i) = self.live.iter().rposition(|l| l.uid == uid) {
            self.live.remove(i);
        }
    }

    pub fn release_holds(&mut self, holds: &[u32]) {
        for uid in holds.iter().rev() {
            if let Some(i) = self.live.iter().rposition(|l| l.uid == *uid) {
                let l = self.live.remove(i);
                self.release(&l.what);
            }
        }
    }

    pub fn release_all_holds(&mut self, vals: &[Val]) {
        for v in vals {
            self.release_holds(&v.holds);
        }
    }

    pub fn release(&mut self, what: &Held) {
        match what {
            Held::Value { ty, x, null } => {
                let l = self.layout(*ty);
                self.o.release(&l, x, *null);
            }
            Held::Slot(ty, s) => {
                let l = self.layout(*ty);
                self.o.release_at(&l, Addr::slot(*s, 0), Mem::Slot, true);
            }
            Held::Cell(ty, p) => {
                let drop = self.u.drop_cell(*ty);
                self.o.b.inst(Inst::Release { p: *p, null: false, fixed: false, drop });
            }
            Held::Char { byte, s } => {
                let wide = self.o.b.cold_block();
                let next = self.o.b.block();
                let c = Cmp::Int { cc: Cc::Ae, w: W::W32, a: *byte, b: Opnd::I(128) };
                self.o.b.inst(Inst::Exit { c, to: wide });
                self.o.b.jump(next);
                self.o.b.begin(wide);
                let drop = self.u.drop_of(TypeTable::STR);
                // It may have been moved away.
                self.o.b.inst(Inst::Release { p: *s, null: true, fixed: true, drop });
                self.o.b.jump(next);
                self.o.b.begin(next);
            }
            Held::Error(p) => {
                let drop = Drop::Class(Sym::Data(self.u.class_drops()));
                self.o.b.inst(Inst::Release { p: *p, null: true, fixed: false, drop });
            }
        }
    }

    pub fn open(&mut self) {
        self.scopes.push(Scope { live: self.live.len(), chars: self.chars.len(), pins: self.pins.len() });
    }

    /// Ends a scope and releases what it owns.
    pub fn close(&mut self) {
        let s = self.scopes.pop().unwrap();
        let vars = self.live.split_off(s.live);
        if !self.dead {
            for l in vars.iter().rev() {
                self.release(&l.what);
            }
        }
        self.chars.truncate(s.chars);
        self.pins.truncate(s.pins);
    }

    /// Characters that the innermost scope declared so far.
    /// They are not forgotten when the scope ends, so that the step of a loop can use them.
    pub fn take_chars(&mut self) -> Vec<Char> {
        let first = self.scopes.last().unwrap().chars;
        self.chars.split_off(first.min(self.chars.len()))
    }

    /// Block that releases everything alive and then goes to the current error handler.
    pub fn pad(&mut self) -> B {
        let h = self.handlers.last_mut().unwrap();
        h.used = true;
        let (mut at, base) = (h.block, h.live);
        for i in base..self.live.len() {
            let uid = self.live[i].uid;
            at = match self.pads.get(&(at, uid)).copied() {
                Some(b) => b,
                None => {
                    let pad = self.o.b.cold_block();
                    self.pads.insert((at, uid), pad);
                    let here = self.o.b.current();
                    let cold = std::mem::replace(&mut self.o.b.cold, true);
                    self.o.b.begin(pad);
                    let what = self.live[i].what.clone();
                    self.release(&what);
                    self.o.b.jump(at);
                    self.o.b.cold = cold;
                    self.o.b.resume(here);
                    pad
                }
            };
        }
        at
    }

    pub fn check_raise(&mut self) {
        let to = self.pad();
        let a = Addr::sym(Rt::wr_err.sym(), 0);
        let c = Cmp::Mem { cc: Cc::Ne, k: crate::mir::Kind::I64, a, b: Opnd::I(0), mem: Mem::Global };
        self.o.b.inst(Inst::Exit { c, to });
    }

    /// Ends the program with a message.
    pub fn panic(&mut self, msg: &str, loc: u32) {
        let msg = self.u.data.borrow_mut().c_text(msg);
        self.panic_at(X::I(super::data::address(msg)), loc);
    }

    pub fn panic_at(&mut self, msg: X, loc: u32) {
        let args = vec![self.o.arg(msg), Arg::Int(loc as i64)];
        self.o.b.call_unit(Rt::wr_panic.sym(), args);
        self.o.b.term(Term::Never);
        self.dead = true;
    }

    /// Ends the program with a message when `c` is true.
    pub fn check(&mut self, c: Cmp, msg: &str, loc: u32) {
        let msg = Sym::Data(self.u.data.borrow_mut().c_text(msg));
        self.o.b.inst(Inst::Check { c, panic: Panic { msg, loc } });
    }

    // ------------------------------------------------------------- values

    /// A value without meaning, for places that are not reached.
    pub fn nothing(&self, ty: TypeId) -> Val {
        let l = self.layout(ty);
        let own = if self.is_rc(ty) { Own::Borrowed } else { Own::None };
        Val { fixed: true, ..Val::new(ty, l.leaves.iter().map(|l| zero(l.kind)).collect(), own) }
    }

    /// The value in registers of its own.
    pub fn copy(&mut self, v: Val) -> Val {
        if v.regs == Regs::Fresh {
            return v;
        }
        let l = self.layout(v.ty);
        Val { x: self.o.copy(&v.x, &l), regs: Regs::Fresh, ..v }
    }

    /// Registers an owned value, so that it is released when something goes wrong before it is used.
    pub fn spill(&mut self, v: Val) -> Val {
        if v.own != Own::Owned || v.temp.is_some() || v.fixed {
            return v;
        }
        let mut v = self.copy(v);
        v.temp = Some(self.push(Held::Value { ty: v.ty, x: v.x.clone(), null: false }));
        v.uses.clear();
        let holds = std::mem::take(&mut v.holds);
        self.release_holds(&holds);
        v
    }

    /// Makes the consumer the owner of the reference.
    pub fn own(&mut self, v: Val) -> Val {
        match v.own {
            Own::Borrowed if v.fixed => {
                self.release_holds(&v.holds);
                Val { own: Own::Owned, holds: vec![], slots: vec![], movable: None, ..v }
            }
            Own::Borrowed => {
                if let Some(l) = v.movable {
                    if let Some(v) = self.try_move(l, &v) {
                        return v;
                    }
                }
                let l = self.layout(v.ty);
                self.o.retain(&l, &v.x);
                let v = Val { own: Own::Owned, slots: vec![], movable: None, ..v };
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
        let seen = self.u.t.is_observable(local.ty) && !local.hidden;
        if self.pins.contains(&l) || !v.holds.is_empty() || (!self.returning && seen) {
            return None;
        }
        let mut r = Val::new(v.ty, v.x.clone(), Own::Owned);
        r.regs = v.regs;
        if info.scope == self.scopes.len() && !local.mutated {
            // Nothing after this point can see the variable.
            self.forget(uid);
            return Some(r);
        }
        let r = self.spill(r);
        let lay = self.layout(local.ty);
        match &info.home {
            Home::Regs(x) => {
                for (leaf, x) in lay.leaves.iter().zip(x.iter()) {
                    if let (true, X::V(d)) = (leaf.count != crate::layout::Count::No, *x) {
                        self.o.set(d, X::I(0));
                    }
                }
            }
            Home::Slot(s) => self.o.clear(&lay, Addr::slot(*s, 0), Mem::Slot),
            _ => unreachable!("only variables of this function own references"),
        }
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

    /// The leaves of an owned value that is consumed now.
    pub fn take(&mut self, v: &Val) -> Xs {
        if let Some(uid) = v.temp {
            self.forget(uid);
        }
        v.x.clone()
    }

    /// An owned value leaves `live`. Only for code that consumes it.
    pub fn unregister(&mut self, v: Val) -> Val {
        if let Some(uid) = v.temp {
            self.forget(uid);
        }
        Val { temp: None, ..v }
    }

    pub fn flags(&self, e: &Expr) -> u8 {
        match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::None
            | ExprKind::FuncRef(_) => 0,
            ExprKind::Local(l) => effects::local_flags(self.f, *l),
            _ => self.u.fx.flags(self.f, e),
        }
    }

    /// Evaluates operands from left to right.
    pub fn seq(&mut self, items: &[(&'a Expr, Mode)], after: After) -> Vec<Val> {
        let pins = self.pins.len();
        let mut vals: Vec<Val> = Vec::with_capacity(items.len());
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
                let danger = later & WL != 0 && !v.uses.is_empty()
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
            if v.own == Own::Owned && later & W != 0 {
                v = self.spill(v);
            }
            if v.regs == Regs::Mutable && (later & WL != 0 || after.local.is_some()) {
                v = self.copy(v);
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

    /// Evaluates for the side effects only.
    pub fn discard(&mut self, v: Val) {
        if v.own == Own::Owned && !v.fixed {
            match v.temp {
                Some(uid) => self.release_holds(&[uid]),
                None => {
                    let l = self.layout(v.ty);
                    self.o.release(&l, &v.x, false);
                }
            }
        }
        self.release_holds(&v.holds);
    }

    /// What was computed from others: it lives as long as they do.
    pub fn with(&mut self, mut r: Val, vals: &[Val]) -> Val {
        if r.own == Own::None {
            self.release_all_holds(vals);
            return r;
        }
        for v in vals {
            r.holds.extend(&v.holds);
            r.uses.extend(&v.uses);
        }
        r
    }

}

/// The local that a place is a part of, unless the path goes through a reference.
fn place_root(types: &TypeTable, e: &Expr) -> Option<LocalId> {
    match &e.kind {
        ExprKind::Local(l) => Some(*l),
        ExprKind::Field(b, _) if matches!(types.get(b.ty), Type::Struct(_)) => place_root(types, b),
        ExprKind::TupleField(b, _) => place_root(types, b),
        _ => None,
    }
}
