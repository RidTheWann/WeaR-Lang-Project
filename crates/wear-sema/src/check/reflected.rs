//! Which operand answers `a + b`: the left one with `__add__`, or the right one with `__radd__`.
//!
//! The right one is asked first if its class stands below that of the left one and has a `__radd__` of its own:
//! `Base() + Derived()`. It is asked at all only if the two have different classes.

use super::exprs::*;
use super::ops::op_name;
use super::*;
use wear_ir::Builtin;
use wear_syntax::ast::BinOp;

impl<'a> Checker<'a> {
    /// The operator of one of the two objects. `Err` gives the operands back if neither has it.
    pub(super) fn object_operator(&mut self, op: BinOp, a: TExpr, b: TExpr, span: Span) -> Result<TExpr, (TExpr, TExpr)> {
        let (_, _, reflected) = op_name(op);
        let (at_all, below) = self.right_classes(a.ty, b.ty, reflected);
        if at_all.is_none() && below.is_empty() {
            return self.left_operator(op, a, b, span);
        }
        let (mut setup, a) = self.hoist(a, "a");
        let (more, b) = self.hoist(b, "b");
        setup.extend(more);
        let normal = match self.left_operator(op, a.clone(), b.clone(), span) {
            Ok(x) => x,
            Err(ab) => return Err(ab),
        };
        let mut r = normal.clone();
        if let Some(k) = at_all {
            r = self.right_if_below(k, reflected, &a, &b, &normal, span);
        }
        let below = below.into_iter().map(|k| (k, self.right_if_below(k, reflected, &a, &b, &normal, span))).collect();
        Ok(self.choose_by_class(setup, b, below, r, span))
    }

    /// Classes that have the method `reflected` of their own, below the type `a` of the left operand: the one that the
    /// type `b` has it from, and those below `b`.
    fn right_classes(&mut self, a: Ty, b: Ty, reflected: &str) -> (Option<Ty>, Vec<Ty>) {
        let (TyK::Nom(da, _), TyK::Nom(db, _)) = (self.t.get(a), self.t.get(b)) else { return (None, vec![]) };
        if self.d.ty(da).children.is_empty() || !self.is_class(a) || !self.is_class(b) || self.cxr().env.is_std {
            return (None, vec![]);
        }
        let own = |s: &Self, t: Ty| matches!(s.t.kind_ref(t), &TyK::Nom(d, _) if s.d.ty(d).methods.contains_key(reflected));
        let mut first = Some(b);
        while let Some(t) = first.filter(|t| !own(self, *t)) {
            first = self.base_type(t);
        }
        let first = first.filter(|t| *t != a && self.is_subtype(*t, a) && !matches!(self.t.kind_ref(*t), &TyK::Nom(d, _) if d == da || self.d.is_a(da, d)));
        let related = self.d.is_a(da, db) || self.d.is_a(db, da);
        let mut below = if related { self.classes_below(b) } else { vec![] };
        below.retain(|t| own(self, *t) && *t != a && self.is_subtype(*t, a) && self.may_have_objects(*t));
        (first, below)
    }

    /// `b.__radd__(a)`, where `b` is of the class `k`, if the class of `a` stands above `k`; else `normal`.
    fn right_if_below(&mut self, k: Ty, reflected: &str, a: &TExpr, b: &TExpr, normal: &TExpr, span: Span) -> TExpr {
        let right = match self.is_subtype(b.ty, k) {
            true => b.clone(),
            false => TExpr::new(TK::Downcast(b.clone().boxed()), k, span),
        };
        if !self.accepts(right.ty, reflected, a) {
            return normal.clone();
        }
        let before = self.moment();
        let answer = self.method_call_typed(right, reflected, vec![a.clone()], span);
        if self.always_refuses(&answer, k, reflected) {
            self.go_back(&before);
            return normal.clone();
        }
        // The type of `a` stands above `k`, but its object may be of a class beside or below it.
        let mut others: Vec<(Ty, bool)> = vec![];
        for c in self.classes_below(a.ty) {
            let above = c != k && self.is_subtype(k, c);
            let before = others.iter().rev().find(|o| self.is_subtype(c, o.0)).is_none_or(|o| o.1);
            if above != before && self.may_have_objects(c) {
                others.push((c, above));
            }
        }
        let others = others.into_iter().map(|(c, above)| (c, if above { answer.clone() } else { normal.clone() })).collect();
        self.choose_by_class(vec![], a.clone(), others, answer, span)
    }

    /// The call `r` of an operator ends with `return NotImplemented` for operands of these types, in the class `ty` and
    /// in those below it.
    fn always_refuses(&mut self, r: &TExpr, ty: Ty, method: &str) -> bool {
        let refuses = matches!(r.kind, TK::Call(i, _) | TK::CallMethod(i, _) if self.insts[i.ix()].only_raises);
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return refuses };
        let mut below = self.d.ty(d).children.clone();
        while let Some(c) = below.pop() {
            if self.d.ty(c).methods.contains_key(method) {
                return false;
            }
            below.extend(&self.d.ty(c).children);
        }
        let of_program = self.find_method(ty, method, Some(1)).is_some_and(|m| crate::refusal::refuses(self.d.func(m.0).def));
        refuses && of_program
    }

    fn left_operator(&mut self, op: BinOp, a: TExpr, b: TExpr, span: Span) -> Result<TExpr, (TExpr, TExpr)> {
        let (_, method, reflected) = op_name(op);
        let (ka, kb) = (self.t.get(a.ty), self.t.get(b.ty));
        let has_right = matches!(kb, TyK::Nom(..)) && self.find_method(b.ty, reflected, Some(1)).is_some();
        let mut refused = false;
        if matches!(ka, TyK::Nom(..) | TyK::Set(_) | TyK::Dict(..)) && self.find_method(a.ty, method, Some(1)).is_some() {
            // `2 * v`-like calls on the right operand only when the left one cannot do it.
            if self.accepts(a.ty, method, &b) || !self.accepts(b.ty, reflected, &a) {
                if !has_right {
                    return Ok(self.method_call_typed(a, method, vec![b], span));
                }
                let r = self.method_call_typed(a.clone(), method, vec![b.clone()], span);
                // `return NotImplemented` for everything of this type: the right operand is asked.
                if !self.always_refuses(&r, a.ty, method) {
                    return Ok(r);
                }
                refused = true;
            }
        }
        if !has_right {
            return Err((a, b));
        }
        if !refused || !self.is_subtype(a.ty, b.ty) && !self.is_subtype(b.ty, a.ty) {
            return Ok(self.right_operator(a, b, reflected, span));
        }
        // Two objects of the same class: Python does not ask the second one.
        let alone = |s: &Self, t: Ty| !s.is_class(t) || matches!(s.t.kind_ref(t), &TyK::Nom(d, _) if s.d.ty(d).children.is_empty());
        if self.t.zonk(a.ty) == self.t.zonk(b.ty) && alone(self, a.ty) {
            return Err((a, b));
        }
        let (mut setup, a) = self.hoist(a, "a");
        let (more, b) = self.hoist(b, "b");
        setup.extend(more);
        let names = [&a, &b].map(|x| TExpr::new(TK::TypeName(x.clone().boxed()), STR, span)).into();
        let same = builtin(Builtin::StrEq, names, BOOL, span);
        let refusal = self.method_call_typed(a.clone(), method, vec![b.clone()], span);
        let stop = TStmt { kind: TS::If(same, vec![TStmt { kind: TS::Expr(refusal), span }], vec![]), span };
        setup.push(stop);
        let r = self.right_operator(a, b, reflected, span);
        Ok(block(setup, r))
    }

    fn right_operator(&mut self, a: TExpr, b: TExpr, reflected: &str, span: Span) -> TExpr {
        if a.is_literal() {
            return self.method_call_typed(b, reflected, vec![a], span);
        }
        let (st, r) = self.temp("a", a);
        let x = self.method_call_typed(b, reflected, vec![r], span);
        block(vec![st], x)
    }
}
