//! Which values the integer variables of a program can have, for the whole program at once.
//!
//! JavaScript numbers are exact up to 2^53, so generated code checks every result that could be
//! larger, and an index that could be negative takes a slower path. Knowing that a parameter is
//! always a list position or a small constant removes most of these checks from inner loops.
//!
//! The analysis ignores the order of statements: a variable has one range for its whole life, the
//! union of everything that is ever stored in it. Ranges only grow; after a few steps they jump to
//! the next of a few fixed limits, so that the search ends.

use crate::analysis::{walk_block, Facts};
use crate::expr::int_limits;
use crate::func::builtin_range;
use crate::js::{Range, ANY_INT, MAX_SAFE};
use std::collections::{BTreeSet, HashMap};
use wear_ir::*;

/// Something that holds an integer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Var {
    Local(u32, u32),
    Return(u32),
    Global(u32),
    Struct(u32, u32),
    /// By the root of the class hierarchy: subclasses share the fields of their base class.
    Class(u32, u32),
}

#[derive(Clone, Copy, Debug)]
struct Known {
    range: Range,
    steps: u8,
}

pub struct Ranges {
    known: HashMap<Var, Known>,
    /// Objects can come from outside or go there, so their fields can have any value.
    open: bool,
    /// Class to the root of its hierarchy.
    roots: Vec<u32>,
}

struct Solver<'p> {
    p: &'p Program,
    out: Ranges,
    changed: BTreeSet<Var>,
}

impl Ranges {
    pub fn new(p: &Program, facts: &Facts) -> Ranges {
        let roots = (0..p.classes.len())
            .map(|i| {
                let mut c = i;
                while let Some(base) = p.classes[c].base {
                    c = base.0 as usize;
                }
                c as u32
            })
            .collect();
        let hosts = p.externs.iter().flat_map(|e| e.params.iter().chain([&e.ret]).copied());
        let exports = p.funcs.iter().filter(|f| f.export.is_some());
        let exports = exports.flat_map(|f| f.params.iter().map(|l| f.locals[l.0 as usize].ty).chain([f.ret]));
        let mut seen = BTreeSet::new();
        let open = hosts.chain(exports).any(|t| has_objects(p, t, &mut seen));
        let mut s = Solver { p, out: Ranges { known: HashMap::new(), open, roots }, changed: BTreeSet::new() };
        s.unknown(facts);
        s.solve();
        s.out
    }

    fn get(&self, v: Var, limits: Range) -> Range {
        match self.known.get(&v) {
            Some(k) => (k.range.0.max(limits.0), k.range.1.min(limits.1)),
            // Never stored: code that is never reached.
            None => limits,
        }
    }

    pub fn local(&self, f: FuncId, l: LocalId, limits: Range) -> Range {
        self.get(Var::Local(f.0, l.0), limits)
    }

    pub fn returned(&self, f: FuncId, limits: Range) -> Range {
        self.get(Var::Return(f.0), limits)
    }

    pub fn global(&self, g: GlobalId, limits: Range) -> Range {
        self.get(Var::Global(g.0), limits)
    }

    /// Field `i` of an object or struct of type `base`.
    pub fn field(&self, base: &Type, i: u32, limits: Range) -> Range {
        self.field_var(base, i).map_or(limits, |v| self.get(v, limits))
    }

    fn field_var(&self, base: &Type, i: u32) -> Option<Var> {
        if self.open {
            return None;
        }
        match base {
            Type::Struct(s) => Some(Var::Struct(s.0, i)),
            Type::Class(c) => Some(Var::Class(self.roots[c.0 as usize], i)),
            _ => None,
        }
    }
}

fn has_objects(p: &Program, t: TypeId, seen: &mut BTreeSet<TypeId>) -> bool {
    if !seen.insert(t) {
        return false;
    }
    match p.types.get(t) {
        Type::Struct(_) | Type::Class(_) | Type::Enum(_) => true,
        Type::Optional(t) | Type::List(t) | Type::Set(t) => has_objects(p, *t, seen),
        Type::Dict(k, v) => has_objects(p, *k, seen) || has_objects(p, *v, seen),
        Type::Tuple(ts) => ts.iter().any(|t| has_objects(p, *t, seen)),
        // What closures take and return is not tracked, but an object may pass through them.
        Type::Func { params, ret } => params.iter().any(|t| has_objects(p, *t, seen)) || has_objects(p, *ret, seen),
        _ => false,
    }
}

impl<'p> Solver<'p> {
    fn limits(&self, ty: TypeId) -> Option<Range> {
        match self.p.types.get(ty) {
            Type::Int(kind) => Some(int_limits(*kind)),
            _ => None,
        }
    }

    /// Everything that is also set from places this analysis does not see.
    fn unknown(&mut self, facts: &Facts) {
        let p = self.p;
        let mut free: BTreeSet<u32> = BTreeSet::new();
        free.insert(p.main.0);
        free.extend(p.uncaught.map(|f| f.0));
        for class in &p.classes {
            free.extend(class.vtable.iter().flatten().chain(&class.del).map(|f| f.0));
        }
        free.extend(p.key_ops.values().flat_map(|k| [k.hash.0, k.eq.0]));
        for (i, f) in p.funcs.iter().enumerate() {
            if f.export.is_some() || f.is_closure {
                free.insert(i as u32);
            }
            walk_block(&f.body, &mut |_| {}, &mut |e| {
                if let ExprKind::FuncRef(g) | ExprKind::Closure { func: g, .. } = &e.kind {
                    free.insert(g.0);
                }
            });
        }
        for (i, f) in p.funcs.iter().enumerate() {
            let facts = &facts.funcs[i];
            for (l, local) in f.locals.iter().enumerate() {
                let Some(limits) = self.limits(local.ty) else { continue };
                // The other side of a capture assigns without us knowing.
                let shared = facts.captured[l] && facts.assigned[l];
                if shared || free.contains(&(i as u32)) && f.params.contains(&LocalId(l as u32)) {
                    self.out.known.insert(Var::Local(i as u32, l as u32), Known { range: limits, steps: 0 });
                }
            }
        }
        // Before anything is assigned, globals and the fields of new objects are zero.
        for (i, g) in p.globals.iter().enumerate() {
            if self.limits(g.ty).is_some() {
                self.out.known.insert(Var::Global(i as u32), Known { range: (0, 0), steps: 0 });
            }
        }
        for (i, class) in p.classes.iter().enumerate() {
            for (n, field) in class.fields.iter().enumerate() {
                if self.limits(field.ty).is_some() {
                    self.out.known.insert(Var::Class(self.out.roots[i], n as u32), Known { range: (0, 0), steps: 0 });
                }
            }
        }
    }

    fn solve(&mut self) {
        let p = self.p;
        // Who has to be looked at again when a variable changes.
        let mut readers: HashMap<Var, BTreeSet<usize>> = HashMap::new();
        for (i, f) in p.funcs.iter().enumerate() {
            walk_block(&f.body, &mut |_| {}, &mut |e| {
                let var = match &e.kind {
                    ExprKind::Call(g, _) => Some(Var::Return(g.0)),
                    ExprKind::Global(g) => Some(Var::Global(g.0)),
                    ExprKind::Field(base, n) => self.out.field_var(p.types.get(base.ty), *n),
                    _ => None,
                };
                if let (Some(var), Some(_)) = (var, self.limits(e.ty)) {
                    readers.entry(var).or_default().insert(i);
                }
            });
        }
        let mut waiting: BTreeSet<usize> = (0..p.funcs.len()).collect();
        while let Some(i) = waiting.pop_first() {
            self.changed.clear();
            self.func(i as u32, &p.funcs[i]);
            for var in std::mem::take(&mut self.changed) {
                match var {
                    Var::Local(f, _) => {
                        waiting.insert(f as usize);
                    }
                    _ => waiting.extend(readers.get(&var).into_iter().flatten()),
                }
            }
        }
    }

    fn func(&mut self, id: u32, f: &'p Func) {
        let mut stores: Vec<(Var, Range)> = vec![];
        // Both callbacks add to the list.
        let list = std::cell::RefCell::new(&mut stores);
        let this = &*self;
        let store = |var: Var, e: &Expr| {
            if let Some(r) = this.eval(id, e) {
                list.borrow_mut().push((var, r));
            }
        };
        let place_var = |place: &Expr| match &place.kind {
            ExprKind::Local(l) => Some(Var::Local(id, l.0)),
            ExprKind::Global(g) => Some(Var::Global(g.0)),
            ExprKind::Field(base, n) => this.out.field_var(this.p.types.get(base.ty), *n),
            _ => None,
        };
        walk_block(
            &f.body,
            &mut |s| match &s.kind {
                StmtKind::Let(l, Some(e)) => store(Var::Local(id, l.0), e),
                StmtKind::Assign(place, e) => {
                    if let Some(var) = place_var(place) {
                        store(var, e);
                    }
                }
                StmtKind::OpAssign(place, op, e) => {
                    if let (Some(var), Type::Int(kind)) = (place_var(place), this.p.types.get(place.ty)) {
                        if let (Some(a), Some(b)) = (this.eval(id, place), this.eval(id, e)) {
                            list.borrow_mut().push((var, op_range(*op, *kind, a, b)));
                        }
                    }
                }
                StmtKind::Return(Some(e)) => store(Var::Return(id), e),
                StmtKind::ForRange { var, start, end, step, .. } => {
                    if let (Some(a), Some(b)) = (this.eval(id, start), this.eval(id, end)) {
                        let range = if *step > 0 { (a.0, (b.1 - 1).max(a.0)) } else { ((b.0 + 1).min(a.1), a.1) };
                        list.borrow_mut().push((Var::Local(id, var.0), range));
                    }
                }
                _ => {}
            },
            &mut |e| match &e.kind {
                ExprKind::Call(g, args) => {
                    for (l, a) in this.p.funcs[g.0 as usize].params.iter().zip(args) {
                        store(Var::Local(g.0, l.0), a);
                    }
                }
                ExprKind::Closure { func, captures } => {
                    for (inner, outer) in this.p.funcs[func.0 as usize].captures.iter().zip(captures) {
                        if let Some(known) = this.out.known.get(&Var::Local(id, outer.0)) {
                            list.borrow_mut().push((Var::Local(func.0, inner.0), known.range));
                        }
                    }
                }
                ExprKind::StructLit(s, args) => {
                    for (i, a) in args.iter().enumerate() {
                        store(Var::Struct(s.0, i as u32), a);
                    }
                }
                _ => {}
            },
        );
        for (var, range) in stores {
            self.join(var, range);
        }
    }

    fn join(&mut self, var: Var, new: Range) {
        let Some(k) = self.out.known.get_mut(&var) else {
            self.out.known.insert(var, Known { range: new, steps: 0 });
            self.changed.insert(var);
            return;
        };
        if new.0 >= k.range.0 && new.1 <= k.range.1 {
            return;
        }
        let mut range = (k.range.0.min(new.0), k.range.1.max(new.1));
        if k.steps >= 2 {
            const LOW: [i128; 4] = [0, -1, i32::MIN as i128, ANY_INT.0];
            const HIGH: [i128; 4] = [i32::MAX as i128, u32::MAX as i128, 1 << 33, ANY_INT.1];
            if range.0 < k.range.0 {
                range.0 = LOW.into_iter().find(|v| *v <= range.0).unwrap_or(ANY_INT.0);
            }
            if range.1 > k.range.1 {
                range.1 = HIGH.into_iter().find(|v| *v >= range.1).unwrap_or(ANY_INT.1);
            }
        }
        *k = Known { range, steps: k.steps.saturating_add(1) };
        self.changed.insert(var);
    }

    /// Values of an integer expression; `None` if it is not one, or if it was never reached so far.
    fn eval(&self, id: u32, e: &Expr) -> Option<Range> {
        let limits = self.limits(e.ty)?;
        let known = |var: Var| self.out.known.get(&var).map(|k| (k.range.0.max(limits.0), k.range.1.min(limits.1)));
        Some(match &e.kind {
            ExprKind::Int(v) => {
                let v = (*v).clamp(limits.0, limits.1);
                (v, v)
            }
            ExprKind::Local(l) => known(Var::Local(id, l.0))?,
            ExprKind::Global(g) => known(Var::Global(g.0))?,
            ExprKind::Call(g, _) => known(Var::Return(g.0))?,
            ExprKind::Field(base, i) => match self.out.field_var(self.p.types.get(base.ty), *i) {
                Some(var) => known(var)?,
                None => limits,
            },
            ExprKind::Block(_, v) => self.eval(id, v)?,
            ExprKind::Cond(_, a, b) => match (self.eval(id, a), self.eval(id, b)) {
                (Some(a), Some(b)) => (a.0.min(b.0), a.1.max(b.1)),
                (a, b) => a.or(b)?,
            },
            ExprKind::Binary(op, a, b) => {
                let Type::Int(kind) = self.p.types.get(e.ty) else { return Some(limits) };
                op_range(*op, *kind, self.eval(id, a)?, self.eval(id, b)?)
            }
            ExprKind::Unary(UnOp::Neg, a) => {
                let a = self.eval(id, a)?;
                fit((-a.1, -a.0), limits)
            }
            ExprKind::Cast(a) if self.limits(a.ty).is_some() => fit(self.eval(id, a)?, limits),
            ExprKind::Cast(a) if matches!(self.p.types.get(a.ty), Type::Bool) => (0, 1),
            ExprKind::Builtin(b, _) => builtin_range(*b).unwrap_or(limits),
            _ => limits,
        })
    }
}

/// What is left of an exact result after the overflow check, or after wrapping around.
fn fit(r: Range, limits: Range) -> Range {
    if r.0 >= limits.0 && r.1 <= limits.1 {
        r
    } else if limits.1 == MAX_SAFE && r.0 <= limits.1 && r.1 >= limits.0 {
        (r.0.max(limits.0), r.1.min(limits.1))
    } else {
        limits
    }
}

/// Result of `a op b`; larger than necessary where it does not matter.
fn op_range(op: BinOp, kind: IntKind, x: Range, y: Range) -> Range {
    let limits = int_limits(kind);
    let size = x.0.abs().max(x.1.abs());
    let exact = match op {
        BinOp::Add => (x.0 + y.0, x.1 + y.1),
        BinOp::Sub => (x.0 - y.1, x.1 - y.0),
        BinOp::Mul => {
            let c = [x.0 * y.0, x.0 * y.1, x.1 * y.0, x.1 * y.1];
            (c.into_iter().min().unwrap_or(0), c.into_iter().max().unwrap_or(0))
        }
        BinOp::FloorDiv if x.0 >= 0 && y.0 > 0 => (x.0 / y.1, x.1 / y.0),
        BinOp::FloorDiv if x.0 >= 0 && y.0 >= 0 => (0, x.1),
        BinOp::FloorDiv => (-size, size),
        BinOp::Mod if x.0 >= 0 && y.0 > 0 => (0, x.1.min(y.1 - 1)),
        BinOp::Mod => (if y.0 < 0 { y.0 + 1 } else { 0 }, if y.1 > 0 { y.1 - 1 } else { 0 }),
        BinOp::BitAnd if x.0 >= 0 && y.0 >= 0 => (0, x.1.min(y.1)),
        BinOp::BitAnd if x.0 >= 0 => (0, x.1),
        BinOp::BitAnd if y.0 >= 0 => (0, y.1),
        BinOp::BitOr | BinOp::BitXor if x.0 >= 0 && y.0 >= 0 => {
            (0, (1i128 << (128 - (x.1.max(y.1) as u128).leading_zeros())) - 1)
        }
        BinOp::Shl if x.0 >= 0 && kind.bits() == 64 => (0, limits.1),
        BinOp::Shr if x.0 >= 0 => (0, x.1),
        BinOp::Shr => (x.0, x.1.max(0)),
        _ => limits,
    };
    fit(exact, limits)
}
