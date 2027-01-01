//! `__Outcome[T]`, the elements of `await gather(..., return_exceptions=True)`: each is a result or the error that
//! came instead of it. `isinstance(r, Exception)` tells them apart; where a result is needed without such a test,
//! the running program checks that it is one.

use super::exprs::*;
use super::*;
use wear_syntax::ast::CmpOp;

impl<'a> Checker<'a> {
    /// The type of the results, if `ty` is the type of such elements.
    pub(super) fn outcome(&self, ty: Ty) -> Option<Ty> {
        match self.t.kind_ref(ty) {
            TyK::Nom(d, args) if Some(*d) == self.d.outcome_class => args.first().copied(),
            _ => None,
        }
    }

    fn is_error_class(&mut self, ty: Ty) -> bool {
        let error = self.error_type();
        self.is_class(ty) && self.is_subtype(ty, error)
    }

    /// `x`, known to hold a `to`.
    pub(super) fn part_of_outcome(&mut self, x: TExpr, to: Ty) -> TExpr {
        let span = x.span;
        let part = if self.is_error_class(to) { "__failure" } else { "__got" };
        self.method_call_typed(x, part, vec![], span)
    }

    /// The result in `x`, checked by the running program. `x` itself if it is something else.
    pub(super) fn settled(&mut self, x: TExpr) -> TExpr {
        if self.cxr().env.is_std || self.outcome(x.ty).is_none() {
            return x;
        }
        let span = x.span;
        if self.outcome(x.ty).is_some_and(|t| self.is_lost(t)) {
            return self.lost_result(span);
        }
        self.method_call_typed(x, "__need", vec![], span)
    }

    /// An error is true, a result as itself.
    pub(super) fn outcome_truth(&mut self, x: TExpr) -> TExpr {
        let Some(result) = self.outcome(x.ty) else { return x };
        let (st, r) = self.hoist(x, "r");
        let failed = self.method_call_typed(r.clone(), "__failed", vec![], r.span);
        let got = self.part_of_outcome(r, result);
        let got = self.truthy(got);
        block(st, or(failed, got))
    }

    /// `a == b` is false for an error; everything else needs a result.
    pub(super) fn outcome_cmp(&mut self, op: CmpOp, a: TExpr, b: TExpr, span: Span) -> TExpr {
        let one = self.outcome(a.ty).is_some() != self.outcome(b.ty).is_some();
        if !one || !matches!(op, CmpOp::Eq | CmpOp::Ne) {
            let (a, b) = (self.settled(a), self.settled(b));
            return self.cmp_typed(op, a, b, span);
        }
        let (mut st, a) = self.hoist(a, "a");
        let (more, b) = self.hoist(b, "b");
        st.extend(more);
        let mut test = boolean(true, span);
        let mut part = |s: &mut Self, x: TExpr| match s.outcome(x.ty) {
            Some(t) => {
                test = not(s.method_call_typed(x.clone(), "__failed", vec![], span));
                s.part_of_outcome(x, t)
            }
            None => x,
        };
        let (a, b) = (part(self, a), part(self, b));
        let same = self.cmp_typed(CmpOp::Eq, a, b, span);
        let same = and(test, same);
        TExpr { span, ..block(st, if op == CmpOp::Ne { not(same) } else { same }) }
    }

    /// `isinstance(x, T)` for an `x` that is a result of type `result` or an error. None: it can be neither.
    pub(super) fn outcome_test(&mut self, x: &TExpr, result: Ty, target: Ty, span: Span) -> Option<Cond> {
        let error = self.error_type();
        let of_error = self.is_error_class(target);
        let (plain, optional) = match self.t.get(result) {
            TyK::Optional(t) => (t, true),
            _ => (result, false),
        };
        if !of_error && self.has_kinds(plain) {
            return self.outcome_kind_test(x, result, target, span);
        }
        let all = match of_error {
            true => target == error,
            false => {
                match self.is_class(plain) && self.is_class(target) {
                    true if self.is_subtype(plain, target) => true,
                    true if self.is_subtype(target, plain) => false,
                    true => return None,
                    false => {
                        let is_int = target == INT && plain == BOOL;
                        if !is_int && !self.same_kind(plain, target) {
                            return None;
                        }
                        true
                    }
                }
            }
        };
        let path = self.test_path(x);
        let (st, r) = if x.is_simple() { (vec![], x.clone()) } else { self.hoist(x.clone(), "r") };
        let failed = self.method_call_typed(r.clone(), "__failed", vec![], span);
        let first = if of_error { failed } else { not(failed) };
        let expr = match all {
            // None is no result of this type.
            true if optional && !of_error => {
                let got = self.part_of_outcome(r, result);
                and(first, not(is_none(got)))
            }
            true => first,
            false => {
                let inner = self.part_of_outcome(r, target);
                and(first, TExpr::new(TK::IsInstance(inner.boxed(), target), BOOL, span))
            }
        };
        let mut no = self.cxr().flow.clone();
        if let Some(p) = path {
            if all && (of_error || !optional) {
                let yes = std::mem::replace(&mut self.cx().flow, no);
                self.set_narrow(p.clone(), if of_error { result } else { error });
                no = std::mem::replace(&mut self.cx().flow, yes);
            }
            self.set_narrow(p, if of_error || !all { target } else { result });
        }
        Some(Cond { expr: block(st, expr), yes: std::mem::take(self.flow()), no, known: None })
    }

    /// The same for a result of type `Json`: only the running program knows what it is.
    fn outcome_kind_test(&mut self, x: &TExpr, result: Ty, target: Ty, span: Span) -> Option<Cond> {
        let (st, r) = if x.is_simple() { (vec![], x.clone()) } else { self.hoist(x.clone(), "r") };
        let failed = self.method_call_typed(r.clone(), "__failed", vec![], span);
        let got = self.part_of_outcome(r, result);
        let Cond { expr, yes, no, .. } = self.kind_test(&got, target, false, span)?;
        *self.flow() = yes;
        if let Some(p) = self.test_path(x) {
            self.set_narrow(p, result);
        }
        Some(Cond { expr: block(st, and(not(failed), expr)), yes: std::mem::take(self.flow()), no, known: None })
    }

    /// `x is none` for the results of functions that give none back.
    pub(super) fn outcome_is_none(&mut self, x: TExpr, result: Ty, span: Span) -> Cond {
        let path = self.test_path(&x);
        let (st, r) = if x.is_simple() { (vec![], x) } else { self.hoist(x, "r") };
        let failed = self.method_call_typed(r.clone(), "__failed", vec![], span);
        let got = self.part_of_outcome(r, result);
        let expr = block(st, and(not(failed), is_none(got)));
        let mut no = self.cxr().flow.clone();
        if let (Some(p), true) = (path, self.is_nothing(result)) {
            let error = self.error_type();
            let yes = std::mem::replace(&mut self.cx().flow, no);
            self.set_narrow(p, error);
            no = std::mem::replace(&mut self.cx().flow, yes);
        }
        Cond { expr, yes: std::mem::take(self.flow()), no, known: None }
    }
}
