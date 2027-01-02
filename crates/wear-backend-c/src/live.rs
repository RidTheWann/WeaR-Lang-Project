//! Last uses of locals, so that references can be moved instead of counted.

use crate::bits::BitSet;
use crate::cursor::Cursors;
use crate::types::Types;
use crate::walk::{self, Node};
use std::collections::HashSet;
use wear_ir::*;

#[derive(Default)]
pub struct LastUse {
    /// `Local` expressions after which the variable is not read again before it is assigned.
    uses: HashSet<*const Expr>,
    /// The same for the captures of a `Closure` expression.
    captures: HashSet<(*const Expr, usize)>,
    /// Locals that occur in one of the two.
    locals: BitSet,
}

impl LastUse {
    pub fn is_last(&self, e: &Expr) -> bool {
        self.uses.contains(&(e as *const Expr))
    }
    pub fn is_last_capture(&self, e: &Expr, i: usize) -> bool {
        self.captures.contains(&(e as *const Expr, i))
    }
    /// The reference may be moved out of the local, which is empty afterwards.
    pub fn may_move(&self, l: LocalId) -> bool {
        self.locals.contains(l.0 as usize)
    }
}

/// Classic backward analysis over the structured IR. Loops are iterated until nothing changes; only
/// the last round records results.
struct Live<'a> {
    f: &'a Func,
    t: &'a Types<'a>,
    found: LastUse,
    record: bool,
    /// What is live at the targets of break, continue, return and at the current error handler.
    brk: Vec<BitSet>,
    cont: Vec<BitSet>,
    ret: BitSet,
    exc: BitSet,
}

/// Below this loop nesting the exact analysis (which visits inner loops repeatedly) is replaced by the
/// assumption that everything used in a loop is live at its start.
const EXACT_DEPTH: usize = 5;

pub fn last_uses(t: &Types, f: &Func) -> LastUse {
    let mut live = Live {
        f,
        t,
        found: LastUse::default(),
        record: true,
        brk: vec![],
        cont: vec![],
        ret: BitSet::default(),
        exc: BitSet::default(),
    };
    live.block(&f.body, &mut BitSet::default());
    live.found
}

impl Live<'_> {
    fn tracked(&self, l: LocalId) -> bool {
        let local = &self.f.locals[l.0 as usize];
        !local.boxed && self.t.is_rc(local.ty)
    }

    fn used(&mut self, l: LocalId, live: &mut BitSet) -> bool {
        self.tracked(l) && live.insert(l.0 as usize) && !self.exc.contains(l.0 as usize)
    }

    fn block(&mut self, b: &[Stmt], live: &mut BitSet) {
        b.iter().rev().for_each(|s| self.stmt(s, live));
    }

    fn stmt(&mut self, s: &Stmt, live: &mut BitSet) {
        match &s.kind {
            StmtKind::Let(l, value) => {
                live.remove(l.0 as usize);
                value.iter().for_each(|e| self.expr(e, live));
            }
            StmtKind::Assign(place, value) => {
                if let ExprKind::Local(l) = place.kind {
                    live.remove(l.0 as usize);
                    self.expr(value, live);
                } else {
                    self.expr(value, live);
                    self.expr(place, live);
                }
            }
            StmtKind::OpAssign(place, _, value) | StmtKind::StrAppend(place, value) => {
                if let ExprKind::Local(l) = place.kind {
                    live.insert(l.0 as usize);
                    self.expr(value, live);
                } else {
                    self.expr(value, live);
                    self.expr(place, live);
                }
            }
            StmtKind::If(c, a, b) => {
                let mut other = live.clone();
                self.block(a, &mut other);
                self.block(b, live);
                live.union(&other);
                self.expr(c, live);
            }
            StmtKind::Loop { cond, body, step } => {
                let out = live.clone();
                *live = self.repeat(s, &out, &mut |me, at_end| {
                    let mut l = at_end.clone();
                    me.block(step, &mut l);
                    me.cont.push(l.clone());
                    me.brk.push(out.clone());
                    me.block(body, &mut l);
                    me.cont.pop();
                    me.brk.pop();
                    l.union(&out);
                    me.expr(cond, &mut l);
                    l
                });
            }
            StmtKind::ForRange { start, end, body, .. } => {
                let out = live.clone();
                let head = self.repeat(s, &out, &mut |me, at_end| {
                    let mut l = at_end.clone();
                    l.union(&out);
                    me.cont.push(l.clone());
                    me.brk.push(out.clone());
                    me.block(body, &mut l);
                    me.cont.pop();
                    me.brk.pop();
                    l
                });
                live.union(&head);
                self.expr(end, live);
                self.expr(start, live);
            }
            StmtKind::Break => *live = self.brk.last().cloned().unwrap_or_default(),
            StmtKind::Continue => *live = self.cont.last().cloned().unwrap_or_default(),
            StmtKind::Return(value) => {
                *live = self.ret.clone();
                value.iter().for_each(|e| self.expr(e, live));
            }
            StmtKind::Raise(e) => {
                *live = self.exc.clone();
                self.expr(e, live);
            }
            StmtKind::Try { body, catches, finally } => self.try_stmt(body, catches, finally.as_deref(), live),
            StmtKind::Expr(_) | StmtKind::Print { .. } | StmtKind::Block(_) => {
                let mut nodes = vec![];
                walk::stmt_children(s, &mut |n| nodes.push(n));
                for n in nodes.into_iter().rev() {
                    match n {
                        Node::Expr(e) => self.expr(e, live),
                        Node::Block(b) => self.block(b, live),
                    }
                }
            }
        }
    }

    /// `round` maps what is live after an iteration to what is live before it.
    fn repeat(&mut self, s: &Stmt, out: &BitSet, round: &mut dyn FnMut(&mut Self, &BitSet) -> BitSet) -> BitSet {
        let record = std::mem::replace(&mut self.record, false);
        let mut head = BitSet::default();
        if self.brk.len() >= EXACT_DEPTH {
            head = out.clone();
            let mut add = |e: &Expr| match &e.kind {
                ExprKind::Local(l) => {
                    head.insert(l.0 as usize);
                }
                ExprKind::Closure { captures, .. } => {
                    for c in captures {
                        head.insert(c.0 as usize);
                    }
                }
                _ => {}
            };
            walk::stmt_children(s, &mut |n| walk::each_expr(n, &mut add));
        } else {
            loop {
                let next = round(self, &head);
                if !head.union(&next) {
                    break;
                }
            }
        }
        self.record = record;
        if record {
            head.union(&round(self, &head.clone()));
        }
        head
    }

    fn try_stmt(&mut self, body: &[Stmt], catches: &[Catch], finally: Option<&[Stmt]>, live: &mut BitSet) {
        let saved = (self.brk.clone(), self.cont.clone(), self.ret.clone(), self.exc.clone());
        if let Some(fin) = finally {
            // The block runs on every way out, so everything live at any target is live after it.
            let mut l = live.clone();
            for s in self.brk.iter().chain(&self.cont).chain([&self.ret, &self.exc]) {
                l.union(s);
            }
            self.block(fin, &mut l);
            self.brk.iter_mut().chain(&mut self.cont).for_each(|s| *s = l.clone());
            self.ret = l.clone();
            self.exc = l.clone();
            *live = l;
        }
        let mut handlers = self.exc.clone();
        for c in catches {
            let mut l = live.clone();
            self.block(&c.body, &mut l);
            if let Some(v) = c.var {
                l.remove(v.0 as usize);
            }
            handlers.union(&l);
        }
        // An error can end the body at any point.
        self.exc = handlers;
        self.block(body, live);
        live.union(&self.exc);
        (self.brk, self.cont, self.ret, self.exc) = saved;
    }

    fn expr(&mut self, e: &Expr, live: &mut BitSet) {
        match &e.kind {
            ExprKind::Local(l) => {
                if self.used(*l, live) && self.record {
                    self.found.uses.insert(e);
                    self.found.locals.insert(l.0 as usize);
                }
            }
            ExprKind::Closure { captures, .. } => {
                for (i, l) in captures.iter().enumerate().rev() {
                    if self.used(*l, live) && self.record {
                        self.found.captures.insert((e, i));
                        self.found.locals.insert(l.0 as usize);
                    }
                }
            }
            ExprKind::And(a, b) | ExprKind::Or(a, b) => {
                let mut l = live.clone();
                self.expr(b, &mut l);
                live.union(&l);
                self.expr(a, live);
            }
            ExprKind::Cond(c, a, b) => {
                let mut l = live.clone();
                self.expr(a, &mut l);
                self.expr(b, live);
                live.union(&l);
                self.expr(c, live);
            }
            _ => {
                let mut nodes = vec![];
                walk::expr_children(e, &mut |n| nodes.push(n));
                for n in nodes.into_iter().rev() {
                    match n {
                        Node::Expr(e) => self.expr(e, live),
                        Node::Block(b) => self.block(b, live),
                    }
                }
            }
        }
    }
}

// --------------------------------------------------------- parameter passing

/// Which parameters each function takes over from its caller instead of borrowing them: those that
/// it stores, returns or changes anyway. The caller can then move a temporary into the call.
///
/// Functions that are reached through tables or closures keep the plain convention, and so do values
/// whose end can be observed, since moving them would end them early.
pub fn owned_params(t: &Types, last: &[LastUse], cursors: &[Cursors], fixed: &BitSet) -> Vec<BitSet> {
    let funcs = &t.p.funcs;
    let mut owned = vec![BitSet::default(); funcs.len()];
    let eligible = |n: usize, i: usize| {
        let f = &funcs[n];
        let ty = f.locals[f.params[i].0 as usize].ty;
        t.is_rc(ty) && !t.is_observable(ty) && !(f.self_inout && i == 0) && !cursors[n].contains(f.params[i])
    };
    for (n, f) in funcs.iter().enumerate().filter(|(n, _)| !fixed.contains(*n)) {
        for i in (0..f.params.len()).filter(|i| eligible(n, *i)) {
            let l = &f.locals[f.params[i].0 as usize];
            if l.mutated || l.boxed {
                owned[n].insert(i);
            }
        }
    }
    loop {
        let mut changed = false;
        for (n, f) in funcs.iter().enumerate().filter(|(n, _)| !fixed.contains(*n)) {
            let mut c = Consumed { last: &last[n], owned: &owned, locals: BitSet::default() };
            c.block(&f.body);
            let consumed = c.locals;
            for i in (0..f.params.len()).filter(|i| eligible(n, *i)) {
                if consumed.contains(f.params[i].0 as usize) && !owned[n].contains(i) {
                    owned[n].insert(i);
                    changed = true;
                }
            }
        }
        if !changed {
            return owned;
        }
    }
}

/// Finds locals whose last use hands the reference on. Mirrors where the generator asks for an owned
/// value.
struct Consumed<'a> {
    last: &'a LastUse,
    owned: &'a [BitSet],
    locals: BitSet,
}

impl Consumed<'_> {
    fn block(&mut self, b: &[Stmt]) {
        for s in b {
            match &s.kind {
                StmtKind::Let(_, Some(v)) | StmtKind::Return(Some(v)) | StmtKind::Raise(v) => self.take(v),
                StmtKind::Assign(place, v) => {
                    self.look(place);
                    self.take(v);
                }
                _ => walk::stmt_children(s, &mut |n| self.node(n)),
            }
        }
    }

    fn node(&mut self, n: Node) {
        match n {
            Node::Expr(e) => self.look(e),
            Node::Block(b) => self.block(b),
        }
    }

    /// The value is needed as an owned reference.
    fn take(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Local(l) => {
                if self.last.is_last(e) {
                    self.locals.insert(l.0 as usize);
                }
            }
            ExprKind::Some(a) | ExprKind::Upcast(a) | ExprKind::Downcast(a) | ExprKind::Unwrap { expr: a, .. } => {
                self.take(a)
            }
            ExprKind::Cond(c, a, b) => {
                self.look(c);
                self.take(a);
                self.take(b);
            }
            ExprKind::Block(b, v) => {
                self.block(b);
                self.take(v);
            }
            _ => self.look(e),
        }
    }

    fn look(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Call(f, args) => {
                for (i, a) in args.iter().enumerate() {
                    if self.owned[f.0 as usize].contains(i) { self.take(a) } else { self.look(a) }
                }
            }
            ExprKind::StructLit(_, args)
            | ExprKind::EnumLit(_, _, args)
            | ExprKind::TupleLit(args)
            | ExprKind::ListLit(args) => args.iter().for_each(|a| self.take(a)),
            ExprKind::DictLit(pairs) => {
                for (k, v) in pairs {
                    self.look(k);
                    self.take(v);
                }
            }
            ExprKind::Builtin(b @ (Builtin::ListPush | Builtin::ListInsert), args) => {
                let at = if *b == Builtin::ListPush { 1 } else { 2 };
                for (i, a) in args.iter().enumerate() {
                    if i == at { self.take(a) } else { self.look(a) }
                }
            }
            ExprKind::Closure { captures, .. } => {
                for (i, l) in captures.iter().enumerate() {
                    if self.last.is_last_capture(e, i) {
                        self.locals.insert(l.0 as usize);
                    }
                }
            }
            _ => walk::expr_children(e, &mut |n| self.node(n)),
        }
    }
}
