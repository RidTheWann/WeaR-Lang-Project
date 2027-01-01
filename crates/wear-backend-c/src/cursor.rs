//! Variables that walk through a data structure without counting references.
//!
//! ```text
//! node = self.root
//! while node is not none:
//!     node = node.left if key < node.key else node.right
//! ```
//!
//! `node` only ever refers to objects that the tree keeps alive, and nothing in its scope changes the
//! tree. Such a variable is a plain pointer. The conditions for a variable `v` with scope `S`:
//!
//! * every value assigned to `v` is a path (fields, elements, payloads) that starts at a variable which
//!   outlives `S` and is not assigned in `S` (a *root*), or at another cursor;
//! * no statement in `S` overwrites a slot of a type that occurs on one of the paths.

use crate::bits::BitSet;
use crate::effects::{self, Effects};
use crate::types::Types;
use crate::walk::{self, Node};
use std::collections::HashMap;
use wear_ir::*;

#[derive(Default)]
pub struct Cursors {
    /// Roots of each cursor. They must not be moved while the cursor is in scope.
    pub roots: HashMap<LocalId, Vec<LocalId>>,
}

impl Cursors {
    pub fn contains(&self, l: LocalId) -> bool {
        self.roots.contains_key(&l)
    }
}

/// Everything known about one local.
#[derive(Default)]
struct Def<'a> {
    /// All values that are ever assigned.
    values: Vec<&'a Expr>,
    /// Statements after the `Let`, or the whole body for parameters.
    scope: Option<&'a [Stmt]>,
    /// Modified other than by assigning the whole variable, or bound by a loop or `except`.
    special: bool,
}

struct Finder<'a> {
    t: &'a Types<'a>,
    fx: &'a Effects<'a>,
    f: &'a Func,
    defs: Vec<Def<'a>>,
    candidates: BitSet,
}

/// Locals that `node` declares or assigns.
struct Touched {
    declared: BitSet,
    assigned: BitSet,
}

pub fn cursors<'a>(t: &'a Types<'a>, fx: &'a Effects<'a>, f: &'a Func) -> Cursors {
    let interesting = |l: &Local| l.mutated && !l.boxed && t.is_rc(l.ty);
    if !f.locals.iter().any(interesting) {
        return Cursors::default();
    }
    let mut finder = Finder { t, fx, f, defs: vec![], candidates: BitSet::default() };
    finder.defs.resize_with(f.locals.len(), Def::default);
    for p in &f.params {
        finder.defs[p.0 as usize].scope = Some(&f.body);
    }
    finder.collect(&f.body);
    for (i, l) in f.locals.iter().enumerate() {
        let d = &finder.defs[i];
        if interesting(l) && !d.special && d.scope.is_some() && !effects::is_inout(f, LocalId(i as u32)) {
            finder.candidates.insert(i);
        }
    }
    // Cursors may refer to each other; drop the ones that fail until the rest supports itself.
    loop {
        let mut found = Cursors::default();
        for i in finder.candidates.iter() {
            if let Some(roots) = finder.check(LocalId(i as u32)) {
                found.roots.insert(LocalId(i as u32), roots);
            }
        }
        let before = finder.candidates.iter().count();
        if found.roots.len() == before {
            return found;
        }
        finder.candidates = BitSet::default();
        found.roots.keys().for_each(|l| {
            finder.candidates.insert(l.0 as usize);
        });
    }
}

impl<'a> Finder<'a> {
    fn collect(&mut self, b: &'a [Stmt]) {
        for (i, s) in b.iter().enumerate() {
            match &s.kind {
                StmtKind::Let(l, value) => {
                    let d = &mut self.defs[l.0 as usize];
                    d.special |= d.scope.is_some(); // declared twice
                    d.scope = Some(&b[i + 1..]);
                    d.values.extend(value);
                }
                StmtKind::Assign(place, value) => match (&place.kind, effects::root_local(place)) {
                    (ExprKind::Local(l), _) => self.defs[l.0 as usize].values.push(value),
                    (_, Some(l)) => self.defs[l.0 as usize].special = true,
                    _ => {}
                },
                StmtKind::OpAssign(place, ..) | StmtKind::StrAppend(place, _) => {
                    if let Some(l) = effects::root_local(place) {
                        self.defs[l.0 as usize].special = true;
                    }
                }
                StmtKind::ForRange { var, .. } => self.defs[var.0 as usize].special = true,
                StmtKind::Try { catches, .. } => {
                    for v in catches.iter().filter_map(|c| c.var) {
                        self.defs[v.0 as usize].special = true;
                    }
                }
                _ => {}
            }
            walk::stmt_children(s, &mut |n| self.collect_node(n));
        }
    }

    fn collect_node(&mut self, n: Node<'a>) {
        match n {
            Node::Block(b) => self.collect(b),
            Node::Expr(e) => {
                if let ExprKind::Call(g, args) = &e.kind {
                    if self.t.p.funcs[g.0 as usize].self_inout {
                        if let Some(l) = args.first().and_then(effects::root_local) {
                            self.defs[l.0 as usize].special = true;
                        }
                    }
                }
                walk::expr_children(e, &mut |n| self.collect_node(n));
            }
        }
    }

    /// Roots of the candidate, or None when it has to count.
    fn check(&self, l: LocalId) -> Option<Vec<LocalId>> {
        let d = &self.defs[l.0 as usize];
        let scope = d.scope?;
        let mut touched = Touched { declared: BitSet::default(), assigned: BitSet::default() };
        walk::each_stmt(Node::Block(scope), &mut |s| match &s.kind {
            StmtKind::Let(l, _) => {
                touched.declared.insert(l.0 as usize);
            }
            StmtKind::Assign(p, _) | StmtKind::OpAssign(p, _, _) | StmtKind::StrAppend(p, _) => {
                if let Some(l) = effects::root_local(p) {
                    touched.assigned.insert(l.0 as usize);
                }
            }
            // The error is released at the end of its handler.
            StmtKind::Try { catches, .. } => catches.iter().filter_map(|c| c.var).for_each(|v| {
                touched.declared.insert(v.0 as usize);
            }),
            _ => {}
        });
        let mut walk = Paths { finder: self, touched, seen: BitSet::default(), roots: vec![], slots: BitSet::default() };
        walk.seen.insert(l.0 as usize);
        if !d.values.iter().all(|v| walk.path(v)) {
            return None;
        }
        let Paths { roots, slots, .. } = walk;
        let killed = |kills: &BitSet| slots.iter().any(|t| kills.contains(t));
        if killed(&self.fx.del_sum().kills) || scope.iter().any(|s| killed(&self.fx.stmt_sum(self.f, s).kills)) {
            return None;
        }
        Some(roots)
    }
}

struct Paths<'f, 'a> {
    finder: &'f Finder<'a>,
    touched: Touched,
    seen: BitSet,
    roots: Vec<LocalId>,
    /// Types of the slots on the paths.
    slots: BitSet,
}

impl Paths<'_, '_> {
    fn slot(&mut self, t: TypeId) -> bool {
        self.slots.insert(t.0 as usize);
        true
    }

    fn path(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::None | ExprKind::Str(_) | ExprKind::FuncRef(_) => true,
            ExprKind::Some(a) | ExprKind::Upcast(a) | ExprKind::Downcast(a) | ExprKind::Unwrap { expr: a, .. } => self.path(a),
            ExprKind::EnumField(a, ..) => self.path(a),
            ExprKind::Global(_) => self.slot(e.ty),
            ExprKind::Field(a, _) | ExprKind::TupleField(a, _) => self.path(a) && self.slot(e.ty),
            ExprKind::Index { list, .. } => self.path(list) && self.slot(e.ty),
            ExprKind::DictIndex(d, _) => self.path(d) && self.slot(e.ty),
            ExprKind::Builtin(Builtin::DictGet, args) => {
                let value = match self.finder.t.get(args[0].ty) {
                    Type::Dict(_, v) => *v,
                    _ => return false,
                };
                self.path(&args[0]) && self.slot(value)
            }
            ExprKind::Builtin(Builtin::DictKeyAt | Builtin::DictValueAt | Builtin::SetAt, args) => {
                self.path(&args[0]) && self.slot(e.ty)
            }
            ExprKind::Cond(_, a, b) => self.path(a) && self.path(b),
            ExprKind::Local(l) => self.local(*l),
            _ => false,
        }
    }

    fn local(&mut self, l: LocalId) -> bool {
        let i = l.0 as usize;
        let local = &self.finder.f.locals[i];
        if local.boxed || effects::is_inout(self.finder.f, l) {
            // The cell of a variable declared in the scope is released before the scope ends.
            return !self.touched.declared.contains(i) && self.slot(local.ty);
        }
        if self.seen.contains(i) {
            return true;
        }
        let inside = self.touched.declared.contains(i);
        if !inside && !self.touched.assigned.contains(i) {
            self.roots.push(l);
            return true;
        }
        let cursor = self.finder.candidates.contains(i);
        if !inside {
            return cursor; // it lives longer than this variable, and so do its values
        }
        let d = &self.finder.defs[i];
        if d.special || local.mutated && !cursor {
            return false;
        }
        self.seen.insert(i);
        d.values.iter().all(|v| self.path(v))
    }
}
