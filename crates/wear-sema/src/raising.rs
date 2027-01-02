//! `d[k]` with a missing key, `xs[i]` with a wrong index, a division by zero, a failed `assert`,
//! `a, b = xs` with another number of elements, `chr(-1)`, `ord("ab")`, `1 << -1` and `xs[::0]` stop the program. Where a `try` can
//! catch the error of Python, they raise it instead. In the same way `math.sqrt(-1)`, `0.0 ** -1` and `10.0 ** 400` raise an error
//! there, and give nan or an infinity elsewhere.
//!
//! That is the case in the body of such a `try` and in everything that is called from there.
//! Closures, overridden methods, operators and generators can be reached from anywhere, so they
//! raise if any `try` of the program catches the error. All other code pays nothing.
//!
//! Nobody could catch an error of `__hash__`, `__del__` and the `__eq__` of dict keys, which the
//! runtime calls. They and what they call stop the program.

use crate::check::{Checker, InstKind, Op};
use crate::scan;
use crate::tir::*;
use crate::ty::*;
use crate::uses::LamBodies;
use wear_syntax::map::HashMap;

pub type Kinds = u8;

const KINDS: [(Stop, &str); 8] = [
    (Stop::Key, "KeyError"),
    (Stop::Index, "IndexError"),
    (Stop::Zero, "ZeroDivisionError"),
    (Stop::Assert, "AssertionError"),
    (Stop::Value, "ValueError"),
    (Stop::Type, "TypeError"),
    (Stop::Overflow, "OverflowError"),
    (Stop::Runtime, "RuntimeError"),
];
const ALL: Kinds = Kinds::MAX;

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
    /// The function that is looked at, and what is caught around the current place.
    from: usize,
    around: Kinds,
}

impl Walk<'_, '_> {
    fn within(&mut self, b: &TBlock, around: Kinds) {
        let before = std::mem::replace(&mut self.around, around);
        self.block(b);
        self.around = before;
    }
}

impl<'t> Visit<'t> for Walk<'_, '_> {
    fn stmt(&mut self, s: &'t TStmt) {
        let TS::Try { body, catches, finally } = &s.kind else { return inside_stmt(self, s) };
        let here = caught(self.c, catches, finally.is_some());
        self.any |= here;
        let around = self.around;
        self.within(body, around | here);
        let handler = if finally.is_some() { ALL } else { around };
        catches.iter().for_each(|h| self.within(&h.body, handler));
        finally.iter().for_each(|b| self.block(b));
    }

    fn expr(&mut self, e: &'t TExpr) {
        match &e.kind {
            TK::Call(i, _) | TK::CallMethod(i, _) => self.calls.push((self.from, i.ix(), self.around)),
            TK::Func(i) => self.values.push(i.ix()),
            TK::Cmp(how, a, _) => {
                let ty = self.c.t.zonk(a.ty);
                let op = if matches!(how, Cmp::Eq | Cmp::Ne) { Op::Eq } else { Op::Lt };
                if let Some(Some(i)) = self.c.ops.get(&(op, ty)) {
                    self.calls.push((self.from, i.ix(), self.around));
                }
            }
            _ => {}
        }
        inside_expr(self, e);
    }
}

/// `canon[i]` is the instance that is compiled for instance `i`.
pub fn analyse(c: &mut Checker, lams: &LamBodies, canon: &[InstId]) -> Raising {
    let n = c.insts.len();
    // Closures share one node behind the instances.
    let closures = n;
    let mut w = Walk { c, calls: vec![], values: vec![closures], any: 0, from: 0, around: 0 };
    for i in 0..n {
        let Some(body) = w.c.insts[i].body.take() else { continue };
        let any = w.any;
        w.from = i;
        w.block(&body.stmts);
        // The `try` of `__uncaught` is in every program.
        if w.c.uncaught.is_some_and(|u| u.ix() == i) {
            w.any = any;
        }
        w.c.insts[i].body = Some(body);
    }
    w.from = closures;
    lams.values().for_each(|b| w.block(b));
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
        if f.def.is_async || scan::yields(&f.def.body) || (f.has_self() && inst.self_ty.is_some_and(in_family)) {
            values.push(i);
        }
    }
    let of = |i: usize| canon.get(i).map_or(i, |c| c.ix());
    let mut next: HashMap<usize, Vec<(usize, Kinds)>> = HashMap::default();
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
        next.entry(of(from)).or_default().push((of(to), around));
    }
    for v in values {
        raise(of(v), any, &mut todo);
    }
    while let Some(i) = todo.pop() {
        let k = raise(i, 0, &mut todo);
        for (to, _) in next.get(&i).into_iter().flatten() {
            raise(*to, k, &mut todo);
        }
    }
    let mut quiet = vec![0; n + 1];
    let quiet_op = |op: Op, ty: Ty| op == Op::Hash || op == Op::Del || (op == Op::Eq && c.ops.contains_key(&(Op::Hash, ty)));
    let mut todo: Vec<(usize, Kinds)> = c.ops.iter().filter(|o| quiet_op(o.0 .0, o.0 .1)).filter_map(|o| Some((of(o.1.as_ref()?.ix()), ALL))).collect();
    while let Some((i, k)) = todo.pop() {
        if quiet[i] | k != quiet[i] {
            quiet[i] |= k;
            todo.extend(next.get(&i).into_iter().flatten().map(|(to, around)| (*to, k & !around)));
        }
    }
    kinds.iter_mut().zip(quiet).for_each(|(k, q)| *k &= !q);
    kinds.truncate(n);
    let insts = (0..n).map(|i| kinds[of(i)]).collect();
    Raising { insts, any }
}
