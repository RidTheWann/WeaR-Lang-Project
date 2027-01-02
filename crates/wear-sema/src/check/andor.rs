//! `n > 3 and big(n) or small(n)`, `a and x or b and y or z`: what stands before `or` only matters if it counts as
//! true. So each operand gives its value or nothing, and nothing of it is computed twice.

use super::exprs::*;
use super::*;
use wear_syntax::ast::{Expr, ExprKind};

/// An operand of `or`.
enum Part {
    /// A bool: its value is true if it counts.
    Test(TExpr),
    /// The value, or none if it counts as false. With the type of the value.
    Value(TExpr, Ty),
}

/// The value can only be a bool.
pub(super) fn surely_bool(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Compare(..) | ExprKind::Not(_) | ExprKind::Bool(_) => true,
        ExprKind::And(a, b) | ExprKind::Or(a, b) => surely_bool(a) && surely_bool(b),
        _ => false,
    }
}

fn has_and(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::And(..) => true,
        ExprKind::Or(a, b) => has_and(a) || has_and(b),
        _ => false,
    }
}

impl<'a> Checker<'a> {
    /// `a or b` where `a` contains `and`. None: one of the values is unknown or there is no common type.
    pub(super) fn either(&mut self, a: &'a Expr, b: &'a Expr, want: Option<Ty>, as_text: bool, span: Span) -> Option<TExpr> {
        if !has_and(a) {
            return None;
        }
        let start = self.cxr().flow.clone();
        let errors = self.cxr().diags.len();
        let found = self.either_of(a, b, want, as_text, span);
        if found.is_none() {
            self.cx().flow = start;
            self.cx().diags.truncate(errors);
        }
        found
    }

    fn either_of(&mut self, a: &'a Expr, b: &'a Expr, want: Option<Ty>, as_text: bool, span: Span) -> Option<TExpr> {
        let first = self.part(a, want)?;
        let before = self.cxr().flow.clone();
        let y = self.expr(b, want.or(match &first {
            Part::Value(_, t) => Some(*t),
            Part::Test(_) => None,
        }));
        let y = self.require_value(y);
        let after = std::mem::take(self.flow());
        self.cx().flow = after.join(before);
        let ty = self.concrete(y.ty);
        if self.t.has_error(ty) {
            return Some(TExpr::error(span));
        }
        let (x, tx) = match first {
            Part::Test(x) if *self.t.kind_ref(ty) == TyK::Bool => return Some(or(x, y)),
            first => self.as_value(first, span),
        };
        let Some(common) = self.join_values(tx, ty, want, as_text, span) else {
            return as_text.then(|| {
                let x = self.map_part(x, tx, STR, span, |s, x| s.to_str(x));
                let y = self.to_str(y);
                self.first_of(x, y, STR, span)
            });
        };
        let x = self.map_part(x, tx, common, span, |s, x| s.coerce(x, common, &Why::Value));
        let y = self.coerce(y, common, &Why::Value);
        Some(self.first_of(x, y, common, span))
    }

    /// The type of an expression that gives a value of type `a` or one of type `b`. A bool stays one.
    pub(super) fn join_values(&mut self, a: Ty, b: Ty, want: Option<Ty>, as_text: bool, span: Span) -> Option<Ty> {
        let (a, b) = (self.concrete(a), self.concrete(b));
        let one = (*self.t.kind_ref(a) == TyK::Bool) != (*self.t.kind_ref(b) == TyK::Bool);
        if !one || as_text || self.cxr().env.is_std {
            return self.join_operands(a, b, want, as_text, span);
        }
        if let Some(w) = want.filter(|w| self.is_json(*w)) {
            return Some(w);
        }
        for t in [a, b] {
            if self.is_json(t) {
                return Some(t);
            }
        }
        let found = self.mixed(a, b, span);
        self.mix_anyway |= !self.strict && found.is_none() && self.can_be_any(a) && self.can_be_any(b);
        found
    }

    fn none_as(&mut self, ty: Ty, span: Span) -> TExpr {
        TExpr::new(TK::None, self.t.optional(ty), span)
    }

    fn some(&mut self, x: TExpr, ty: Ty) -> TExpr {
        let to = self.t.optional(ty);
        self.coerce(x, to, &Why::Value)
    }

    /// `x` if it is there, else `y`.
    fn first_of(&mut self, x: TExpr, y: TExpr, ty: Ty, span: Span) -> TExpr {
        let (st, r) = self.temp("v", x);
        block(vec![st], TExpr::new(TK::Cond(is_none(r.clone()).boxed(), y.boxed(), unwrap(r, ty, false).boxed()), ty, span))
    }

    fn map_part(&mut self, x: TExpr, from: Ty, to: Ty, span: Span, f: impl FnOnce(&mut Self, TExpr) -> TExpr) -> TExpr {
        if self.t.zonk(from) == self.t.zonk(to) {
            return x;
        }
        let (st, r) = self.temp("v", x);
        let new = f(self, unwrap(r.clone(), from, false));
        let (new, none, ty) = (self.some(new, to), self.none_as(to, span), self.t.optional(to));
        block(vec![st], TExpr::new(TK::Cond(is_none(r).boxed(), none.boxed(), new.boxed()), ty, span))
    }

    fn as_value(&mut self, p: Part, span: Span) -> (TExpr, Ty) {
        match p {
            Part::Value(x, t) => (x, t),
            Part::Test(x) => {
                let (yes, no, ty) = (self.some(boolean(true, span), BOOL), self.none_as(BOOL, span), self.t.optional(BOOL));
                (TExpr::new(TK::Cond(x.boxed(), yes.boxed(), no.boxed()), ty, span), BOOL)
            }
        }
    }

    /// Afterwards the flow is what holds if the value counts as false.
    fn part(&mut self, e: &'a Expr, want: Option<Ty>) -> Option<Part> {
        let span = e.span;
        if surely_bool(e) {
            let c = self.cond(e);
            self.cx().flow = c.no;
            return Some(Part::Test(c.expr));
        }
        match &e.kind {
            ExprKind::And(a, b) => {
                let c = self.cond(a);
                if c.known == Some(false) {
                    self.cx().flow = c.no;
                    return Some(Part::Test(c.expr));
                }
                self.cx().flow = c.yes;
                let p = self.part(b, want)?;
                let after = std::mem::take(self.flow());
                self.cx().flow = after.join(c.no);
                Some(match p {
                    Part::Test(x) => Part::Test(and(c.expr, x)),
                    Part::Value(x, t) => {
                        let (none, ty) = (self.none_as(t, span), self.t.optional(t));
                        Part::Value(TExpr::new(TK::Cond(c.expr.boxed(), x.boxed(), none.boxed()), ty, span), t)
                    }
                })
            }
            ExprKind::Or(a, b) => {
                let x = self.part(a, want)?;
                let before = self.cxr().flow.clone();
                let y = self.part(b, want)?;
                let after = std::mem::take(self.flow());
                self.cx().flow = after.join(before);
                if let (Part::Test(x), Part::Test(y)) = (&x, &y) {
                    return Some(Part::Test(or(x.clone(), y.clone())));
                }
                let ((x, tx), (y, ty)) = (self.as_value(x, span), self.as_value(y, span));
                let common = self.join_values(tx, ty, want, false, span)?;
                let x = self.map_part(x, tx, common, span, |s, x| s.coerce(x, common, &Why::Value));
                let y = self.map_part(y, ty, common, span, |s, y| s.coerce(y, common, &Why::Value));
                let opt = self.t.optional(common);
                let (st, r) = self.temp("v", x);
                Some(Part::Value(block(vec![st], TExpr::new(TK::Cond(is_none(r.clone()).boxed(), y.boxed(), r.boxed()), opt, span)), common))
            }
            _ => {
                let x = self.expr(e, want);
                let x = self.require_value(x);
                let ty = self.concrete(x.ty);
                if self.t.has_error(ty) {
                    return None;
                }
                match self.t.get(ty) {
                    TyK::Bool => Some(Part::Test(x)),
                    TyK::Error | TyK::Var(_) | TyK::Never => None,
                    TyK::NoneT | TyK::Unit => Some(Part::Test(after(x, boolean(false, span)))),
                    k => {
                        let inner = if let TyK::Optional(t) = k { t } else { ty };
                        let (st, r) = self.temp("v", x);
                        let test = self.truthy(r.clone());
                        let v = if inner == ty { r } else { unwrap(r, inner, false) };
                        let (v, none, opt) = (self.some(v, inner), self.none_as(inner, span), self.t.optional(inner));
                        Some(Part::Value(block(vec![st], TExpr::new(TK::Cond(test.boxed(), v.boxed(), none.boxed()), opt, span)), inner))
                    }
                }
            }
        }
    }
}
