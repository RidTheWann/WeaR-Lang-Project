//! Order of evaluation where it is not simply left to right.
//!
//! As in Python, `place = value` runs the right side first, and `print` makes the texts after all
//! arguments have been evaluated. Doing that literally needs temporaries, so it is done only when
//! somebody could notice: `acts` finds out what a call may do.

use super::*;
use wear_ir::Builtin;

/// What running some code can change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Acts {
    /// Nothing that other code sees.
    No,
    /// The contents of containers; or it reads or writes files and the console, or may raise.
    Contents,
    /// Variables and fields too.
    Anything,
}

impl<'a> Checker<'a> {
    pub fn acts(&mut self, e: &TExpr) -> Acts {
        let mut look = Look { c: self, all: Acts::No, fresh: false };
        look.expr(e);
        look.all
    }

    fn inst_acts(&mut self, i: InstId) -> Acts {
        if let Some(Some(a)) = self.inst_acts.get(i.ix()) {
            return *a;
        }
        let inst = &self.insts[i.ix()];
        if self.is_std_inst(inst) {
            // The library knows only what it is given.
            let params = inst.params.clone();
            if params.iter().any(|t| self.may_run_code(*t, 0) || self.t.has_vars(*t)) {
                return Acts::Anything;
            }
        }
        if inst.state != InstState::Done {
            return if self.is_std_inst(inst) { Acts::Contents } else { Acts::Anything };
        }
        let fresh = match &inst.kind {
            InstKind::Fn(f) => &**self.d.func(*f).name() == "__init__",
            InstKind::Ctor { .. } => true,
            InstKind::Module(_) => false,
        };
        let Some(b) = &mut self.insts[i.ix()].body else { return Acts::Anything };
        let stmts = std::mem::take(&mut b.stmts);
        // Recursion adds nothing.
        if self.inst_acts.len() <= i.ix() {
            self.inst_acts.resize(i.ix() + 1, None);
        }
        self.inst_acts[i.ix()] = Some(Acts::No);
        let mut look = Look { c: self, all: Acts::No, fresh };
        look.block(&stmts);
        let all = look.all;
        self.inst_acts[i.ix()] = Some(all);
        if let Some(b) = &mut self.insts[i.ix()].body {
            b.stmts = stmts;
        }
        all
    }

    /// A call can give the variable another value.
    fn is_shared(&self, v: VarId) -> bool {
        let c = self.cxr();
        c.writes().in_closures.contains(&c.vars[v.ix()].name)
    }

    /// The value of `e` may be another one after a call.
    fn may_differ(&self, e: &TExpr) -> bool {
        match &e.kind {
            TK::Var(v) => self.is_shared(*v),
            TK::Lambda(_) | TK::Func(_) => false,
            TK::Global(_) | TK::Field(..) | TK::Index(..) | TK::DictIndex(..) | TK::Block(..) | TK::Builtin(..) | TK::WeakRead(_) => true,
            _ => {
                let mut found = false;
                each_part(e, &mut |x| found = found || self.may_differ(x));
                found
            }
        }
    }

    /// Finding the place gives another result after a call.
    fn place_may_differ(&self, p: &TExpr) -> bool {
        match &p.kind {
            TK::Var(_) | TK::Global(_) => false,
            TK::Field(o, _) if !self.is_class(o.ty) => self.place_may_differ(o),
            TK::Field(o, _) => self.may_differ(o),
            TK::Index(a, b, _) | TK::DictIndex(a, b) => self.may_differ(a) || self.may_differ(b),
            TK::Unwrap(a, _) => self.place_may_differ(a),
            _ => true,
        }
    }

    /// `place = x`. A longer text (`s = s + x`) grows in place.
    pub(super) fn assignment(&mut self, place: TExpr, x: TExpr, span: Span) -> TBlock {
        let kind = match x.kind {
            TK::Concat(mut parts) if parts.len() > 1 && same_place(&place, &parts[0]) => {
                parts.remove(0);
                TS::StrAppend(place, TExpr { kind: TK::Concat(parts), ..x })
            }
            kind => {
                let mut out = vec![];
                let (place, x) = self.value_first(place, TExpr { kind, ..x }, &mut out);
                out.push(TStmt { kind: TS::Assign(place, x), span });
                return out;
            }
        };
        vec![TStmt { kind, span }]
    }

    /// When finding the place or `x` do something, the value is held first.
    pub(super) fn value_first(&mut self, place: TExpr, x: TExpr, out: &mut TBlock) -> (TExpr, TExpr) {
        if matches!(place.kind, TK::Var(_) | TK::Global(_)) || x.is_literal() {
            return (place, x);
        }
        // `xs[i] = (i := 3)`
        let mut set: Vec<VarId> = vec![];
        crate::uses::visit_expr(&x, &mut |_| {}, &mut |s| {
            if let TS::Assign(TExpr { kind: TK::Var(v), .. }, _) = &s.kind {
                set.push(*v);
            }
        });
        let mut sets = false;
        if !set.is_empty() {
            crate::uses::visit_expr(&place, &mut |e| sets |= matches!(&e.kind, TK::Var(v) if set.contains(v)), &mut |_| {});
        }
        let first = sets
            || (self.place_may_differ(&place) && self.acts(&x) != Acts::No)
            || (self.acts(&place) != Acts::No && (self.may_differ(&x) || self.acts(&x) != Acts::No));
        if !first {
            return (place, x);
        }
        let span = place.span;
        let Some(place) = self.recheck(place.clone()) else {
            // Something is known about the class of an object only until the value is evaluated.
            return (self.fix_place(place, out), x);
        };
        let (st, x) = self.temp("v", x);
        out.push(st);
        (TExpr { span, ..place }, x)
    }

    /// `x.next!`, where a test has shown that `x.next` is there: after a call that needs a check.
    /// `None` when that is not possible.
    fn recheck(&self, e: TExpr) -> Option<TExpr> {
        if !self.has_narrowed(&e) {
            return Some(e);
        }
        let TExpr { kind, ty, span } = e;
        let part = |e: Box<TExpr>| self.recheck(*e).map(TExpr::boxed);
        let kind = match kind {
            TK::Unwrap(a, _) => TK::Unwrap(part(a)?, true),
            TK::Field(o, i) => TK::Field(part(o)?, i),
            TK::Index(a, b, u) => TK::Index(part(a)?, part(b)?, u),
            TK::DictIndex(a, b) => TK::DictIndex(part(a)?, part(b)?),
            _ => return None,
        };
        Some(TExpr { kind, ty, span })
    }

    fn has_narrowed(&self, e: &TExpr) -> bool {
        if let TK::Unwrap(a, false) | TK::Downcast(a) = &e.kind {
            if self.may_differ(a) {
                return true;
            }
        }
        let mut found = false;
        each_part(e, &mut |x| found = found || self.has_narrowed(x));
        found
    }

    /// Text made from this value is the same after a call.
    pub(super) fn is_fixed_text(&self, t: Ty) -> bool {
        match self.t.kind_ref(t) {
            TyK::Int(_) | TyK::Float(_) | TyK::Bool | TyK::Str | TyK::NoneT | TyK::Unit | TyK::Error => true,
            TyK::Optional(t) => self.is_fixed_text(*t),
            TyK::Tuple(ts) => ts.iter().all(|t| self.is_fixed_text(*t)),
            _ => false,
        }
    }
}

/// Two expressions that name the same variable, or the same field of the same variable.
fn same_place(a: &TExpr, b: &TExpr) -> bool {
    match (&a.kind, &b.kind) {
        (TK::Var(x), TK::Var(y)) => x == y,
        (TK::Global(x), TK::Global(y)) => x == y,
        (TK::Field(x, i), TK::Field(y, j)) => i == j && same_place(x, y),
        _ => false,
    }
}

/// Finds out what some code does.
struct Look<'c, 'a> {
    c: &'c mut Checker<'a>,
    all: Acts,
    /// The first variable holds an object that is being built, which nobody else knows.
    fresh: bool,
}

impl<'t> Visit<'t> for Look<'_, '_> {
    fn expr(&mut self, e: &'t TExpr) {
        let own = match &e.kind {
            TK::CallClosure(..) | TK::CallMethod(..) | TK::CallExtern(..) => Acts::Anything,
            TK::Call(i, _) => self.c.inst_acts(*i),
            TK::Cmp(_, a, _) | TK::ToStr(a) | TK::Repr(a) | TK::Hash(a) if self.c.may_run_code(a.ty, 0) => Acts::Anything,
            TK::Builtin(b, _) => match b {
                Builtin::ListPop
                | Builtin::ListPush
                | Builtin::ListInsert
                | Builtin::ListRemoveAt
                | Builtin::ListClear
                | Builtin::ListExtend
                | Builtin::ListReverse
                | Builtin::ListSwap
                | Builtin::DictRemove
                | Builtin::DictClear
                | Builtin::SetAdd
                | Builtin::SetRemove
                | Builtin::SetClear
                | Builtin::Sleep
                | Builtin::ReadLine
                | Builtin::ReadFile
                | Builtin::WriteFile
                | Builtin::ReadBytes
                | Builtin::WriteBytes
                | Builtin::FileExists
                | Builtin::RemoveFile
                | Builtin::MakeDir
                | Builtin::ListDir
                | Builtin::Exit
                | Builtin::Panic => Acts::Contents,
                _ => Acts::No,
            },
            TK::Print(..) => Acts::Contents,
            _ => Acts::No,
        };
        self.all = self.all.max(own);
        match &e.kind {
            _ if own == Acts::Anything => {}
            TK::Block(ss, x) => {
                self.expr(x);
                let fresh = std::mem::replace(&mut self.fresh, false);
                self.block(ss);
                self.fresh = fresh;
            }
            _ => inside_expr(self, e),
        }
    }

    fn stmt(&mut self, s: &'t TStmt) {
        let own = match &s.kind {
            TS::Assign(p, _) | TS::OpAssign(p, ..) | TS::StrAppend(p, _) => match &p.kind {
                TK::Var(_) => Acts::No,
                TK::Field(o, _) if self.fresh && matches!(o.kind, TK::Var(VarId(0))) => Acts::No,
                TK::Index(..) | TK::DictIndex(..) => Acts::Contents,
                _ => Acts::Anything,
            },
            TS::Raise(_) => Acts::Contents,
            _ => Acts::No,
        };
        self.all = self.all.max(own);
        inside_stmt(self, s);
    }
}
