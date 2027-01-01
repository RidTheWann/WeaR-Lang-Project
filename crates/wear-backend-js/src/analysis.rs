//! Facts about the whole program that code generation needs, mainly which structs can be shared.
//!
//! JavaScript objects are references, WeaR structs are values. Copying at every read would be
//! correct and slow. A copy can only be told apart from the original if one of the two is modified
//! in place afterwards, so we compute where structs are modified in place at all:
//!
//! * [`Facts::changed`]: struct types with an in-place modification anywhere. Values that contain no
//!   such struct are never copied.
//! * [`Facts::shared_changes`]: types modified inside a list, object, dict, global or captured
//!   variable, that is, where several parts of the program can see it.
//! * [`FuncFacts::effects`]: the same per function, including everything it calls.

use std::collections::{BTreeSet, HashMap, HashSet};
use wear_ir::*;

pub type StructSet = BTreeSet<StructId>;

#[derive(Clone, Debug, Default)]
pub struct FuncFacts {
    /// Per local: target of an assignment (of the whole variable) after its `Let`, also in closures.
    pub assigned: Vec<bool>,
    /// Per local: struct modified in place, also in closures.
    pub in_place: Vec<bool>,
    /// Per local: taken by a closure, or itself taken from the enclosing function.
    pub captured: Vec<bool>,
    /// Per local: every assignment adds (true, false) or subtracts (false, true) a constant.
    pub grows: Vec<bool>,
    pub shrinks: Vec<bool>,
    /// Struct types that a call may modify in shared places.
    pub effects: StructSet,
    /// Struct types modified inside parameter 0 of a `self_inout` method.
    pub self_effects: StructSet,
    /// Struct types with a `self_inout` method that can be running, on a struct in a shared place, when this
    /// function is called.
    pub held: StructSet,
    /// `Local` expressions that read a variable for the last time.
    pub last_reads: HashSet<*const Expr>,
    /// Per local: `[x] * n` of bools that never changes its length and is not used elsewhere. It
    /// becomes an array of bytes, which takes an eighth of the memory.
    pub bytes: Vec<bool>,
}

pub struct Facts {
    pub funcs: Vec<FuncFacts>,
    pub changed: StructSet,
    pub shared_changes: StructSet,
    /// Everything that any closure or function value may modify.
    pub closure_effects: StructSet,
    /// By type: struct types contained by value.
    contained: Vec<StructSet>,
}

/// Where a struct value lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    /// A new value nobody else can see.
    Fresh,
    Local(LocalId),
    /// Inside an object, list, dict, global, captured variable or the caller's variable.
    Shared,
}

/// Calls `f` for the direct sub-expressions of an expression.
pub fn children<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Expr)) {
    use ExprKind::*;
    match &e.kind {
        Int(_) | Float(_) | Bool(_) | Str(_) | None | Local(_) | Global(_) | FuncRef(_) | CurrentClosure
        | Closure { .. } | New(_) => {}
        Some(a) | Unary(_, a) | Cast(a) | Upcast(a) | Downcast(a) | IsInstance(a, _) | IsNone(a) | Field(a, _)
        | TupleField(a, _) | EnumTag(a) | EnumField(a, _, _) => f(a),
        Unwrap { expr, .. } => f(expr),
        Binary(_, a, b) | And(a, b) | Or(a, b) | DictIndex(a, b) => {
            f(a);
            f(b);
        }
        Index { list, index, .. } => {
            f(list);
            f(index);
        }
        Cond(a, b, c) => {
            f(a);
            f(b);
            f(c);
        }
        // Statements are visited by the caller.
        Block(_, v) => f(v),
        CallClosure(c, args) => {
            f(c);
            args.iter().for_each(f);
        }
        Call(_, args) | CallVirtual(_, args) | CallExtern(_, args) | Builtin(_, args) | StructLit(_, args)
        | EnumLit(_, _, args) | TupleLit(args) | ListLit(args) | SetLit(args) => args.iter().for_each(f),
        DictLit(items) => {
            for (k, v) in items {
                f(k);
                f(v);
            }
        }
    }
}

/// Calls `on_expr` for every expression in evaluation order (parents after children) and `on_stmt`
/// for every statement before its parts. Closure bodies are separate functions and not entered.
pub fn walk_block<'a>(b: &'a [Stmt], on_stmt: &mut dyn FnMut(&'a Stmt), on_expr: &mut dyn FnMut(&'a Expr)) {
    for s in b {
        on_stmt(s);
        let mut ex = |e: &'a Expr| walk_expr(e, on_stmt, on_expr);
        match &s.kind {
            StmtKind::Let(_, None) | StmtKind::Break | StmtKind::Continue | StmtKind::Return(None) => {}
            StmtKind::Let(_, Some(e)) | StmtKind::Expr(e) | StmtKind::Return(Some(e)) | StmtKind::Raise(e) => ex(e),
            StmtKind::Assign(a, b) | StmtKind::OpAssign(a, _, b) | StmtKind::StrAppend(a, b) => {
                ex(a);
                ex(b);
            }
            StmtKind::Print { parts, .. } => parts.iter().for_each(ex),
            StmtKind::If(c, a, b) => {
                ex(c);
                walk_block(a, on_stmt, on_expr);
                walk_block(b, on_stmt, on_expr);
            }
            StmtKind::Loop { cond, body, step } => {
                ex(cond);
                walk_block(body, on_stmt, on_expr);
                walk_block(step, on_stmt, on_expr);
            }
            StmtKind::ForRange { start, end, body, .. } => {
                ex(start);
                ex(end);
                walk_block(body, on_stmt, on_expr);
            }
            StmtKind::Try { body, catches, finally } => {
                walk_block(body, on_stmt, on_expr);
                for c in catches {
                    walk_block(&c.body, on_stmt, on_expr);
                }
                if let Some(f) = finally {
                    walk_block(f, on_stmt, on_expr);
                }
            }
            StmtKind::Block(b) => walk_block(b, on_stmt, on_expr),
        }
    }
}

pub fn walk_expr<'a>(e: &'a Expr, on_stmt: &mut dyn FnMut(&'a Stmt), on_expr: &mut dyn FnMut(&'a Expr)) {
    if let ExprKind::Block(stmts, _) = &e.kind {
        walk_block(stmts, on_stmt, on_expr);
    }
    children(e, &mut |c| walk_expr(c, on_stmt, on_expr));
    on_expr(e);
}

impl Facts {
    pub fn new(p: &Program) -> Facts {
        let mut facts = Facts {
            funcs: p.funcs.iter().map(scan_locals).collect(),
            changed: StructSet::new(),
            shared_changes: StructSet::new(),
            closure_effects: StructSet::new(),
            contained: vec![],
        };
        facts.share_captures(p);
        facts.contained = contained_structs(p);
        if facts.contained.iter().any(|c| !c.is_empty()) {
            facts.solve_effects(p);
        }
        for (f, facts) in p.funcs.iter().zip(&mut facts.funcs) {
            find_last_reads(f, facts);
            facts.bytes = find_bytes(p, f);
        }
        facts
    }

    /// A closure and its creator use the same variable: join what is known about it on both sides.
    fn share_captures(&mut self, p: &Program) {
        let mut links: Vec<(FuncId, LocalId, FuncId, LocalId)> = vec![];
        for (i, f) in p.funcs.iter().enumerate() {
            walk_block(&f.body, &mut |_| {}, &mut |e| {
                if let ExprKind::Closure { func, captures } = &e.kind {
                    for (outer, inner) in captures.iter().zip(&p.funcs[func.0 as usize].captures) {
                        links.push((FuncId(i as u32), *outer, *func, *inner));
                    }
                }
            });
        }
        loop {
            let mut again = false;
            for &(f, a, g, b) in &links {
                let (a, b) = (a.0 as usize, b.0 as usize);
                let x = &self.funcs[f.0 as usize];
                let y = &self.funcs[g.0 as usize];
                let joined = (x.assigned[a] || y.assigned[b], x.in_place[a] || y.in_place[b]);
                for (func, local) in [(f, a), (g, b)] {
                    let facts = &mut self.funcs[func.0 as usize];
                    again |= (facts.assigned[local], facts.in_place[local]) != joined || !facts.captured[local];
                    facts.assigned[local] = joined.0;
                    facts.in_place[local] = joined.1;
                    facts.captured[local] = true;
                    // A captured variable can change at any time.
                    facts.grows[local] = false;
                    facts.shrinks[local] = false;
                }
            }
            if !again {
                return;
            }
        }
    }

    /// Fills in [`FuncFacts::held`].
    fn solve_held(&mut self, p: &Program) {
        let mut calls: Vec<BTreeSet<FuncId>> = vec![BTreeSet::new(); p.funcs.len()];
        let mut closures = BTreeSet::new();
        let mut calls_closure = vec![false; p.funcs.len()];
        for (i, f) in p.funcs.iter().enumerate() {
            walk_block(&f.body, &mut |_| {}, &mut |e| match &e.kind {
                ExprKind::Call(g, args) => {
                    calls[i].insert(*g);
                    let mut at = args.first().filter(|_| p.funcs[g.0 as usize].self_inout);
                    if at.is_some_and(|a| self.root(p, FuncId(i as u32), a) != Root::Shared) {
                        at = None;
                    }
                    // The receiver and the structs around it.
                    while let Some(place) = at {
                        if let Type::Struct(id) = p.types.get(place.ty) {
                            self.funcs[g.0 as usize].held.insert(*id);
                        }
                        at = match &place.kind {
                            ExprKind::Field(b, _) | ExprKind::TupleField(b, _) => Some(b),
                            _ => None,
                        };
                    }
                }
                ExprKind::CallVirtual(slot, _) => {
                    calls[i].extend(p.classes.iter().filter_map(|c| c.vtable.get(slot.0 as usize).copied().flatten()));
                }
                ExprKind::CallClosure(..) | ExprKind::CallExtern(..) => calls_closure[i] = true,
                ExprKind::Closure { func, .. } | ExprKind::FuncRef(func) => {
                    closures.insert(*func);
                }
                _ => {}
            });
        }
        let mut again = self.funcs.iter().any(|f| !f.held.is_empty());
        while again {
            again = false;
            for i in 0..p.funcs.len() {
                let held = self.funcs[i].held.clone();
                if held.is_empty() {
                    continue;
                }
                let more = calls_closure[i].then_some(&closures);
                for g in calls[i].iter().chain(more.into_iter().flatten()) {
                    let target = &mut self.funcs[g.0 as usize].held;
                    let before = target.len();
                    target.extend(&held);
                    again |= target.len() != before;
                }
            }
        }
    }

    /// Whether `place` can hold a struct that a method up the call stack modifies.
    pub fn held(&self, p: &Program, func: FuncId, place: &Expr) -> bool {
        let Type::Struct(id) = p.types.get(place.ty) else { return false };
        self.funcs[func.0 as usize].held.contains(id) && self.root(p, func, place) == Root::Shared
    }

    fn solve_effects(&mut self, p: &Program) {
        self.solve_held(p);
        // Direct modifications.
        for (i, f) in p.funcs.iter().enumerate() {
            let mut found: Vec<(Root, StructId)> = vec![];
            walk_block(
                &f.body,
                &mut |s| {
                    if let StmtKind::Assign(place, _) | StmtKind::OpAssign(place, _, _) | StmtKind::StrAppend(place, _) =
                        &s.kind
                    {
                        if let ExprKind::Field(base, _) = &place.kind {
                            if let Type::Struct(id) = p.types.get(base.ty) {
                                found.push((self.root(p, FuncId(i as u32), base), *id));
                            }
                        }
                        if let Type::Struct(id) = p.types.get(place.ty) {
                            if self.held(p, FuncId(i as u32), place) {
                                found.push((Root::Shared, *id));
                            }
                        }
                        // `self = value` in a method that works on the caller's struct.
                        if let (ExprKind::Local(l), Type::Struct(id)) = (&place.kind, p.types.get(place.ty)) {
                            if f.self_inout && f.params.first() == Some(l) {
                                found.push((Root::Local(*l), *id));
                            }
                        }
                    }
                },
                &mut |_| {},
            );
            for (root, id) in found {
                self.changed.insert(id);
                self.note(p, FuncId(i as u32), root, &[id].into());
            }
        }
        // Everything reachable through calls.
        loop {
            let mut again = false;
            for (i, f) in p.funcs.iter().enumerate() {
                let id = FuncId(i as u32);
                let mut effects = StructSet::new();
                let mut inout: Vec<(Root, StructSet)> = vec![];
                walk_block(&f.body, &mut |_| {}, &mut |e| match &e.kind {
                    ExprKind::Call(g, args) => {
                        let g = &self.funcs[g.0 as usize];
                        effects.extend(&g.effects);
                        if let (false, Some(receiver)) = (g.self_effects.is_empty(), args.first()) {
                            inout.push((self.root(p, id, receiver), g.self_effects.clone()));
                        }
                    }
                    ExprKind::CallVirtual(slot, _) => {
                        for class in &p.classes {
                            if let Some(Some(g)) = class.vtable.get(slot.0 as usize) {
                                effects.extend(&self.funcs[g.0 as usize].effects);
                            }
                        }
                    }
                    ExprKind::CallClosure(..) | ExprKind::CallExtern(..) => effects.extend(&self.closure_effects),
                    _ => {}
                });
                again |= self.note(p, id, Root::Shared, &effects);
                for (root, set) in inout {
                    again |= self.note(p, id, root, &set);
                }
            }
            let mut closures = StructSet::new();
            for f in &p.funcs {
                walk_block(&f.body, &mut |_| {}, &mut |e| {
                    if let ExprKind::Closure { func, .. } | ExprKind::FuncRef(func) = &e.kind {
                        closures.extend(&self.funcs[func.0 as usize].effects);
                    }
                });
            }
            again |= closures != self.closure_effects;
            self.closure_effects = closures;
            if !again {
                break;
            }
        }
        for f in &self.funcs {
            self.shared_changes.extend(&f.effects);
        }
    }

    /// Records that `func` modifies structs below `root`. Returns whether that was new.
    fn note(&mut self, p: &Program, func: FuncId, root: Root, set: &StructSet) -> bool {
        if set.is_empty() {
            return false;
        }
        let f = &p.funcs[func.0 as usize];
        let facts = &mut self.funcs[func.0 as usize];
        let add = |target: &mut StructSet| {
            let before = target.len();
            target.extend(set);
            target.len() != before
        };
        match root {
            Root::Fresh => false,
            Root::Shared => add(&mut facts.effects),
            Root::Local(l) => {
                let own_self = f.self_inout && f.params.first() == Some(&l);
                let was = std::mem::replace(&mut facts.in_place[l.0 as usize], true);
                (own_self && add(&mut facts.self_effects)) || !was
            }
        }
    }

    /// Where the struct (or tuple, or optional) that `e` yields lives. Captured variables count as
    /// shared; parameter 0 of a `self_inout` method counts as a local here.
    pub fn root(&self, p: &Program, func: FuncId, e: &Expr) -> Root {
        match &e.kind {
            ExprKind::Local(l) => {
                let facts = &self.funcs[func.0 as usize];
                if facts.captured[l.0 as usize] || p.funcs[func.0 as usize].locals[l.0 as usize].boxed {
                    Root::Shared
                } else {
                    Root::Local(*l)
                }
            }
            ExprKind::Field(base, _) => match p.types.get(base.ty) {
                Type::Struct(_) => self.root(p, func, base),
                _ => Root::Shared,
            },
            // Tuples whose structs are never modified in place are passed around without copying, so
            // others may hold the same tuple.
            ExprKind::TupleField(a, _) if self.contained.get(a.ty.0 as usize).is_some_and(|c| c.is_empty()) => Root::Shared,
            ExprKind::TupleField(a, _) | ExprKind::Some(a) | ExprKind::Upcast(a) | ExprKind::Downcast(a) => {
                self.root(p, func, a)
            }
            ExprKind::Unwrap { expr, .. } => self.root(p, func, expr),
            ExprKind::Block(_, v) => self.root(p, func, v),
            ExprKind::Global(_) | ExprKind::Index { .. } | ExprKind::DictIndex(..) | ExprKind::EnumField(..) => {
                Root::Shared
            }
            ExprKind::Builtin(b, _) => match b {
                // An element taken out of a list may also be in other lists.
                Builtin::DictGet
                | Builtin::DictKeyAt
                | Builtin::DictValueAt
                | Builtin::SetAt
                | Builtin::ListPop
                | Builtin::ListRemoveAt => Root::Shared,
                _ => Root::Fresh,
            },
            ExprKind::Cond(_, a, b) => match (self.root(p, func, a), self.root(p, func, b)) {
                (a, b) if a == b => a,
                (Root::Fresh, x) | (x, Root::Fresh) => x,
                _ => Root::Shared,
            },
            _ => Root::Fresh,
        }
    }

    /// Whether values of this type contain a struct out of `set`.
    pub fn touches(&self, ty: TypeId, set: &StructSet) -> bool {
        !set.is_empty() && self.contained.get(ty.0 as usize).is_some_and(|c| !c.is_disjoint(set))
    }

    /// Whether values of this type ever need a copy.
    pub fn is_mutable(&self, ty: TypeId) -> bool {
        self.touches(ty, &self.changed)
    }

    /// What calling the callee of this call expression may modify; None if `e` is not a call.
    pub fn call_effects(&self, p: &Program, e: &Expr) -> Option<StructSet> {
        match &e.kind {
            ExprKind::Call(g, _) => {
                let g = &self.funcs[g.0 as usize];
                Some(g.effects.union(&g.self_effects).copied().collect())
            }
            ExprKind::CallVirtual(slot, _) => {
                let mut set = StructSet::new();
                for class in &p.classes {
                    if let Some(Some(g)) = class.vtable.get(slot.0 as usize) {
                        set.extend(&self.funcs[g.0 as usize].effects);
                    }
                }
                Some(set)
            }
            ExprKind::CallClosure(..) | ExprKind::CallExtern(..) => Some(self.closure_effects.clone()),
            _ => None,
        }
    }
}

/// Struct types inside values of each type. Lists, dicts, classes and enums are references: what
/// they hold is not part of the value.
fn contained_structs(p: &Program) -> Vec<StructSet> {
    // Tuples cannot be changed, so a struct inside one is only a problem if some place reaches
    // through a tuple.
    let mut through_tuples = false;
    let mut look = |place: &Expr| {
        let mut e = place;
        loop {
            e = match &e.kind {
                ExprKind::TupleField(..) => {
                    through_tuples = true;
                    return;
                }
                ExprKind::Field(a, _) => a,
                ExprKind::Unwrap { expr, .. } => expr,
                _ => return,
            }
        }
    };
    for f in &p.funcs {
        let mut places: Vec<&Expr> = vec![];
        let mut receivers: Vec<&Expr> = vec![];
        walk_block(
            &f.body,
            &mut |s| {
                if let StmtKind::Assign(a, _) | StmtKind::OpAssign(a, _, _) | StmtKind::StrAppend(a, _) = &s.kind {
                    places.push(a);
                }
            },
            &mut |e| {
                if let ExprKind::Call(g, args) = &e.kind {
                    if p.funcs[g.0 as usize].self_inout {
                        receivers.extend(args.first());
                    }
                }
            },
        );
        places.iter().chain(&receivers).for_each(|e| look(e));
    }
    let mut out = vec![StructSet::new(); p.types.len()];
    loop {
        let mut again = false;
        for (id, ty) in p.types.iter() {
            let mut set = StructSet::new();
            match ty {
                Type::Struct(s) => {
                    set.insert(*s);
                    for f in &p.structs[s.0 as usize].fields {
                        set.extend(&out[f.ty.0 as usize]);
                    }
                }
                Type::Optional(t) => set.extend(&out[t.0 as usize]),
                Type::Tuple(ts) if through_tuples => ts.iter().for_each(|t| set.extend(&out[t.0 as usize])),
                _ => {}
            }
            if set.len() != out[id.0 as usize].len() {
                out[id.0 as usize] = set;
                again = true;
            }
        }
        if !again {
            return out;
        }
    }
}

fn scan_locals(f: &Func) -> FuncFacts {
    let n = f.locals.len();
    let mut facts = FuncFacts {
        assigned: vec![false; n],
        in_place: vec![false; n],
        captured: vec![false; n],
        grows: vec![true; n],
        shrinks: vec![true; n],
        ..Default::default()
    };
    for c in &f.captures {
        facts.captured[c.0 as usize] = true;
    }
    for l in f.params.iter().chain(&f.captures) {
        facts.grows[l.0 as usize] = false;
        facts.shrinks[l.0 as usize] = false;
    }
    let constant = |e: &Expr| match &e.kind {
        ExprKind::Int(v) => Some(*v),
        _ => None,
    };
    walk_block(
        &f.body,
        &mut |s| {
            let (place, change) = match &s.kind {
                StmtKind::Assign(place, v) => {
                    let change = match (&place.kind, &v.kind) {
                        (ExprKind::Local(l), ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub), a, b)) => match a.kind {
                            ExprKind::Local(m) if m == *l => constant(b).map(|c| if *op == BinOp::Add { c } else { -c }),
                            _ => None,
                        },
                        _ => None,
                    };
                    (place, change)
                }
                StmtKind::OpAssign(place, BinOp::Add, v) => (place, constant(v)),
                StmtKind::OpAssign(place, BinOp::Sub, v) => (place, constant(v).map(|c| -c)),
                StmtKind::OpAssign(place, ..) | StmtKind::StrAppend(place, _) => (place, None),
                _ => return,
            };
            if let ExprKind::Local(l) = place.kind {
                let l = l.0 as usize;
                facts.assigned[l] = true;
                facts.grows[l] &= change.is_some_and(|c| c >= 0);
                facts.shrinks[l] &= change.is_some_and(|c| c <= 0);
            }
        },
        &mut |_| {},
    );
    facts
}

fn find_bytes(p: &Program, f: &Func) -> Vec<bool> {
    let n = f.locals.len();
    let mut made = vec![0u32; n];
    // Mentions of the variable, and those that work with bytes too.
    let mut all = vec![0u32; n];
    let mut fine = vec![0u32; n];
    let local = |e: &Expr| match &e.kind {
        ExprKind::Local(l) => Some(l.0 as usize),
        _ => None,
    };
    // `len(x)` of the prelude calls `x.len()`.
    let is_len = |mut g: FuncId| loop {
        let f = &p.funcs[g.0 as usize];
        let [Stmt { kind: StmtKind::Return(Some(e)), .. }] = &f.body[..] else { return false };
        let (next, args) = match &e.kind {
            ExprKind::Builtin(Builtin::ListLen, args) => (None, args),
            // Functions are numbered in the order of their first use: this ends.
            ExprKind::Call(h, args) if h.0 > g.0 => (Some(*h), args),
            _ => return false,
        };
        if !matches!(args[..], [Expr { kind: ExprKind::Local(l), .. }] if f.params == [l]) {
            return false;
        }
        match next {
            None => return true,
            Some(h) => g = h,
        }
    };
    let mut bad = vec![];
    let mut captured = vec![];
    walk_block(
        &f.body,
        &mut |s| match &s.kind {
            StmtKind::Let(l, Some(Expr { kind: ExprKind::Builtin(Builtin::ListRepeat, args), .. })) => {
                let single = matches!(&args[0].kind, ExprKind::ListLit(items) if items.len() == 1);
                let bools = matches!(p.types.get(f.locals[l.0 as usize].ty), Type::List(t) if matches!(p.types.get(*t), Type::Bool));
                if single && bools {
                    made[l.0 as usize] += 1;
                }
            }
            StmtKind::Let(l, Some(_)) => bad.push(l.0 as usize),
            StmtKind::OpAssign(Expr { kind: ExprKind::Index { list, .. }, .. }, ..) => bad.extend(local(list)),
            _ => {}
        },
        &mut |e| match &e.kind {
            ExprKind::Local(l) => all[l.0 as usize] += 1,
            ExprKind::Index { list, .. } => {
                if let Some(l) = local(list) {
                    fine[l] += 1;
                }
            }
            ExprKind::Builtin(Builtin::ListLen, args) => {
                if let Some(l) = args.first().and_then(local) {
                    fine[l] += 1;
                }
            }
            ExprKind::Call(g, args) if is_len(*g) => {
                if let Some(l) = args.first().and_then(local) {
                    fine[l] += 1;
                }
            }
            ExprKind::Closure { captures, .. } => captured.extend(captures.iter().map(|l| l.0 as usize)),
            _ => {}
        },
    );
    bad.into_iter().chain(captured).for_each(|l| made[l] = 0);
    (0..n).map(|l| made[l] == 1 && all[l] == fine[l]).collect()
}

/// A read is the last one if nothing after it in evaluation order mentions the variable and it is not
/// inside a loop that the variable's declaration is outside of.
fn find_last_reads(f: &Func, facts: &mut FuncFacts) {
    struct Search {
        /// Innermost loop, 0 = none.
        current: u32,
        loops: u32,
        declared: HashMap<LocalId, u32>,
        last: HashMap<LocalId, (*const Expr, u32)>,
    }
    /// The variable that `place` is a part of is used again after everything visited so far.
    fn used_later(s: &mut Search, place: &Expr) {
        let mut e = place;
        loop {
            e = match &e.kind {
                ExprKind::Field(a, _) | ExprKind::TupleField(a, _) | ExprKind::Some(a) => a,
                ExprKind::Unwrap { expr, .. } => expr,
                ExprKind::Local(l) => {
                    s.last.insert(*l, (std::ptr::null(), 0));
                    return;
                }
                _ => return,
            }
        }
    }
    fn expr(s: &mut Search, e: &Expr) {
        if let ExprKind::Block(stmts, _) = &e.kind {
            block(s, stmts);
        }
        children(e, &mut |c| expr(s, c));
        match &e.kind {
            ExprKind::Call(_, args) | ExprKind::CallVirtual(_, args) | ExprKind::CallClosure(_, args) => {
                args.iter().for_each(|a| used_later(s, a));
            }
            ExprKind::Local(l) => {
                s.last.insert(*l, (e as *const Expr, s.current));
            }
            ExprKind::Closure { captures, .. } => {
                for l in captures {
                    s.last.insert(*l, (std::ptr::null(), 0));
                }
            }
            _ => {}
        }
    }
    fn block(s: &mut Search, b: &[Stmt]) {
        for stmt in b {
            match &stmt.kind {
                StmtKind::Let(l, e) => {
                    if let Some(e) = e {
                        expr(s, e);
                    }
                    s.declared.insert(*l, s.current);
                }
                StmtKind::Break | StmtKind::Continue | StmtKind::Return(None) => {}
                StmtKind::Expr(e) | StmtKind::Return(Some(e)) | StmtKind::Raise(e) => expr(s, e),
                StmtKind::Assign(a, b) | StmtKind::OpAssign(a, _, b) | StmtKind::StrAppend(a, b) => {
                    expr(s, a);
                    expr(s, b);
                    used_later(s, a);
                }
                StmtKind::Print { parts, .. } => parts.iter().for_each(|e| expr(s, e)),
                StmtKind::If(c, a, b) => {
                    expr(s, c);
                    block(s, a);
                    block(s, b);
                }
                StmtKind::Loop { cond, body, step } => {
                    let outer = s.current;
                    s.loops += 1;
                    s.current = s.loops;
                    expr(s, cond);
                    block(s, body);
                    block(s, step);
                    s.current = outer;
                }
                StmtKind::ForRange { var, start, end, body, .. } => {
                    expr(s, start);
                    expr(s, end);
                    let outer = s.current;
                    s.loops += 1;
                    s.current = s.loops;
                    s.declared.insert(*var, s.current);
                    block(s, body);
                    s.current = outer;
                }
                StmtKind::Try { body, catches, finally } => {
                    block(s, body);
                    for c in catches {
                        if let Some(v) = c.var {
                            s.declared.insert(v, s.current);
                        }
                        block(s, &c.body);
                    }
                    if let Some(f) = finally {
                        block(s, f);
                    }
                }
                StmtKind::Block(b) => block(s, b),
            }
        }
    }
    let mut s = Search { current: 0, loops: 0, declared: HashMap::new(), last: HashMap::new() };
    block(&mut s, &f.body);
    for (l, (e, at)) in s.last {
        if !e.is_null() && s.declared.get(&l) == Some(&at) && !facts.captured[l.0 as usize] {
            facts.last_reads.insert(e);
        }
    }
}
