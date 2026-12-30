//! `d[k]` with a missing key, `xs[i]` with a wrong index, a division by zero and a failed `assert`
//! stop the program. Where a `try` can catch the error of Python, they raise it instead.
//!
//! That is the case in the body of such a `try` and in everything that is called from there.
//! Closures, overridden methods, operators and generators can be reached from anywhere, so they
//! raise if any `try` of the program catches the error. All other code pays nothing.

use crate::check::{Checker, InstKind};
use crate::scan;
use crate::tir::*;
use crate::ty::*;
use crate::uses::LamBodies;
use std::collections::HashMap;

pub type Kinds = u8;

const KINDS: [(Stop, &str); 4] = [
    (Stop::Key, "KeyError"),
    (Stop::Index, "IndexError"),
    (Stop::Zero, "ZeroDivisionError"),
    (Stop::Assert, "AssertionError"),
];
const ALL: Kinds = 0b1111;

impl Stop {
    pub fn bit(self) -> Kinds {
        1 << self as u8
    }
}

#[derive(Default)]
pub struct Raising {
    insts: Vec<Kinds>,
    /// What some `try` of the program catches.
    pub any: Kinds,
}

impl Raising {
    pub fn of(&self, i: InstId) -> Kinds {
        self.insts.get(i.ix()).copied().unwrap_or(self.any)
    }
}

/// What the body of this `try` raises.
pub fn caught(c: &mut Checker, catches: &[TCatch], finally: bool) -> Kinds {
    if finally {
        return ALL;
    }
    let mut out = 0;
    for (stop, name) in KINDS {
        let Some(d) = c.d.scopes[0].get(name).and_then(|e| e.ty) else { continue };
        let error = c.t.mk(TyK::Nom(d, std::rc::Rc::from([])));
        if catches.iter().any(|h| c.is_subtype(error, h.class)) {
            out |= stop.bit();
        }
    }
    out
}

struct Walk<'c, 'a> {
    c: &'c mut Checker<'a>,
    /// caller, callee, what is caught around the call
    calls: Vec<(usize, usize, Kinds)>,
    values: Vec<usize>,
    any: Kinds,
}

impl Walk<'_, '_> {
    fn block(&mut self, b: &TBlock, from: usize, around: Kinds) {
        b.iter().for_each(|s| self.stmt(s, from, around));
    }

    fn stmt(&mut self, s: &TStmt, from: usize, around: Kinds) {
        if let TS::Try { body, catches, finally } = &s.kind {
            let here = caught(self.c, catches, finally.is_some());
            self.any |= here;
            self.block(body, from, around | here);
            let handler = if finally.is_some() { ALL } else { around };
            catches.iter().for_each(|h| self.block(&h.body, from, handler));
            finally.iter().for_each(|b| self.block(b, from, around));
            return;
        }
        let (mut parts, mut blocks) = (vec![], vec![]);
        walk_stmt(s, &mut |x| parts.push(x), &mut |b| blocks.push(b));
        parts.into_iter().for_each(|x| self.expr(x, from, around));
        blocks.into_iter().for_each(|b| self.block(b, from, around));
    }

    fn expr(&mut self, e: &TExpr, from: usize, around: Kinds) {
        match &e.kind {
            TK::Call(i, _) | TK::CallMethod(i, _) => self.calls.push((from, i.ix(), around)),
            TK::Func(i) => self.values.push(i.ix()),
            _ => {}
        }
        let (mut parts, mut stmts) = (vec![], vec![]);
        walk_expr(e, &mut |x| parts.push(x), &mut |s| stmts.push(s));
        parts.into_iter().for_each(|x| self.expr(x, from, around));
        stmts.into_iter().for_each(|s| self.stmt(s, from, around));
    }
}

/// `canon[i]` is the instance that is compiled for instance `i`.
pub fn analyse(c: &mut Checker, lams: &LamBodies, canon: &[InstId]) -> Raising {
    let n = c.insts.len();
    // Closures share one node behind the instances.
    let closures = n;
    let mut w = Walk { c, calls: vec![], values: vec![closures], any: 0 };
    for i in 0..n {
        let Some(body) = w.c.insts[i].body.take() else { continue };
        w.block(&body.stmts, i, 0);
        w.c.insts[i].body = Some(body);
    }
    for b in lams.values() {
        w.block(b, closures, 0);
    }
    let Walk { c, calls, mut values, any, .. } = w;
    if any == 0 {
        return Raising { insts: vec![0; n], any };
    }
    values.extend(c.ops.values().flatten().map(|i| i.ix()));
    for (i, inst) in c.insts.iter().enumerate() {
        let InstKind::Fn(f) = &inst.kind else { continue };
        let f = c.d.func(*f);
        let in_family = |t: Ty| match c.t.kind_ref(t) {
            TyK::Nom(d, _) => c.d.ty(*d).base_decl.is_some() || !c.d.ty(*d).children.is_empty(),
            _ => false,
        };
        if scan::yields(&f.def.body) || (f.has_self() && inst.self_ty.is_some_and(in_family)) {
            values.push(i);
        }
    }
    let of = |i: usize| canon.get(i).map_or(i, |c| c.ix());
    let mut next: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut kinds = vec![0; n + 1];
    let mut todo = vec![];
    let mut raise = |i: usize, k: Kinds, todo: &mut Vec<usize>| {
        if kinds[i] | k != kinds[i] {
            kinds[i] |= k;
            todo.push(i);
        }
        kinds[i]
    };
    for (from, to, around) in calls {
        raise(of(to), around, &mut todo);
        next.entry(of(from)).or_default().push(of(to));
    }
    for v in values {
        raise(of(v), any, &mut todo);
    }
    while let Some(i) = todo.pop() {
        let k = raise(i, 0, &mut todo);
        for to in next.get(&i).into_iter().flatten() {
            raise(*to, k, &mut todo);
        }
    }
    kinds.truncate(n);
    let insts = (0..n).map(|i| kinds[of(i)]).collect();
    Raising { insts, any }
}
