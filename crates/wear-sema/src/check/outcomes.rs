//! `__Outcome[T]`, the elements of `await gather(..., return_exceptions=True)`: each is a result or the error that
//! came instead of it. `isinstance(r, Exception)` tells them apart; where a result is needed without such a test,
//! the running program checks that it is one.

use super::exprs::*;
use super::*;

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
        self.method_call_typed(x, "__need", vec![], span)
    }

    /// `isinstance(x, T)` for an `x` that is a result of type `result` or an error. None: it can be neither.
    pub(super) fn outcome_test(&mut self, x: &TExpr, result: Ty, target: Ty, span: Span) -> Option<Cond> {
        let error = self.error_type();
        let of_error = self.is_error_class(target);
        let all = match of_error {
            true => target == error,
            false => {
                let plain = match self.t.get(result) {
                    TyK::Optional(t) => t,
                    _ => result,
                };
                match self.is_class(plain) && self.is_class(target) {
                    true if self.is_subtype(plain, target) => true,
                    true if self.is_subtype(target, plain) => false,
                    true => return None,
                    false => {
                        let is_int = target == INT && plain == BOOL;
                        if !is_int && !self.t.unify(plain, target) {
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
            true => first,
            false => {
                let inner = self.part_of_outcome(r, target);
                and(first, TExpr::new(TK::IsInstance(inner.boxed(), target), BOOL, span))
            }
        };
        let mut no = self.cxr().flow.clone();
        if let Some(p) = path {
            if all {
                let yes = std::mem::replace(&mut self.cx().flow, no);
                self.set_narrow(p.clone(), if of_error { result } else { error });
                no = std::mem::replace(&mut self.cx().flow, yes);
            }
            self.set_narrow(p, if of_error || !all { target } else { result });
        }
        Some(Cond { expr: block(st, expr), yes: std::mem::take(self.flow()), no, known: None })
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
