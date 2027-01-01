//! `abs(row["v"])`, `2 in row["box"]`, `row["tags"] += more` where the running program finds an object, a list or a
//! set in the `Json`: the methods with two underscores that Python calls for an operator or a function.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::things::Unfit;
use super::*;
use wear_syntax::ast::BinOp;

fn returns_self(b: &ast::Block) -> bool {
    let is_self = |e: &ast::Expr| matches!(&e.kind, ast::ExprKind::Name(n) if &**n == "self");
    b.iter().any(|s| {
        matches!(&s.kind, ast::StmtKind::Return(Some(e)) if is_self(e)) || crate::scan::child_blocks(s).into_iter().any(returns_self)
    })
}

impl<'a> Checker<'a> {
    /// `__ask(x, "__abs__", args...)` of the library: what the method of the object gives, as a `Json?`. None if
    /// neither the class of `x` nor the one of the object has such a method, or if it does not take the arguments.
    pub(super) fn ask(&mut self, args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let Some(json) = self.json_type() else { return TExpr::error(span) };
        let ty = self.t.optional(json);
        let nothing = TExpr::new(TK::None, ty, span);
        let mut args = args.into_iter();
        let (Some(x), Some(CallArg { value: Av::E(ast::Expr { kind: ast::ExprKind::Str(name), .. }), .. })) = (args.next(), args.next()) else {
            return TExpr::error(span);
        };
        let x = self.av(&x.value, None);
        let all = if self.may_ask(x.ty, name) { self.classes_with(x.ty, name) } else { vec![] };
        if all.is_empty() {
            return nothing;
        }
        let (first, x) = self.temp("x", x);
        let mut setup = vec![first];
        let mut given = vec![];
        for a in args {
            let v = self.av(&a.value, None);
            given.push(CallArg { name: None, value: Av::T(self.hold(v, &mut setup)) });
        }
        let mut r = nothing;
        for t in all.into_iter().rev() {
            let before = self.moment();
            let own = self.t.zonk(t) == self.t.zonk(x.ty);
            let o = if own { x.clone() } else { TExpr::new(TK::Downcast(x.clone().boxed()), t, span) };
            let v = self.method_call(o, name, span, given.clone(), None, span);
            let v = match self.t.get(v.ty) {
                TyK::Unit | TyK::Never => {
                    let none = self.coerce(TExpr::new(TK::None, NONE_T, span), json, &Why::Value);
                    block(vec![TStmt { kind: TS::Expr(v), span }], none)
                }
                _ => self.coerce(v, json, &Why::Value),
            };
            if matches!(v.kind, TK::Error) || self.is_mistake(&v) || self.failed_since(&before) {
                self.go_back(&before);
                continue;
            }
            let v = TExpr::new(TK::Some(v.boxed()), ty, span);
            r = if own {
                v
            } else {
                let test = TExpr::new(TK::IsInstance(x.clone().boxed(), t), BOOL, span);
                TExpr::new(TK::Cond(test.boxed(), v.boxed(), r.boxed()), ty, span)
            };
        }
        block(setup, r)
    }

    /// Objects of classes, and structs such as `Decimal`. The methods of these that take another value want one of
    /// their own type.
    fn may_ask(&mut self, ty: Ty, method: &str) -> bool {
        if self.is_class(ty) {
            return true;
        }
        let alone = !matches!(method, "__eq__" | "__contains__" | "__getitem__" | "__slice__" | "__divmod__" | "__rdivmod__");
        alone && matches!(self.t.get(ty), TyK::Nom(..)) && !self.is_json(ty)
    }

    /// `0 + x` is another object than `x`: its class has an `__radd__` that knows ints. One with `return self`, as in
    /// `if other == 0: return self`, gives `x` itself.
    pub(super) fn adds_zero(&mut self, x: TExpr) -> bool {
        let Some((f, _)) = self.find_method(x.ty, "__radd__", Some(1)) else { return false };
        if returns_self(&self.d.func(f).def.body) {
            return false;
        }
        let before = self.moment();
        let span = x.span;
        let sum = self.binary(BinOp::Add, int_lit(0, span), x, span);
        let adds = !matches!(sum.kind, TK::Error) && !self.is_mistake(&sum) && !self.failed_since(&before);
        self.go_back(&before);
        adds
    }

    /// Something that the program puts into a `Json` has the method `name`.
    pub(super) fn some_have(&mut self, name: &str) -> bool {
        !self.held_with(name, true).is_empty()
    }

    /// `row["tags"] += more` with a `Json` in `old`: a list, a dict, a set and an object with `__iadd__` change, everything
    /// else gives a new value.
    pub(super) fn change_any(&mut self, op: BinOp, old: &TExpr, y: TExpr, span: Span) -> TExpr {
        let changes = matches!(op, BinOp::Add | BinOp::Mul | BinOp::Sub | BinOp::BitOr | BinOp::BitAnd | BinOp::BitXor);
        let plain = matches!(self.kind(y.ty), TyK::Int(_) | TyK::Float(_) | TyK::Bool) && op != BinOp::Mul;
        if changes && !plain && !matches!(self.kind(y.ty), TyK::Str) {
            self.changes_inside(old);
        }
        if let (BinOp::BitOr, Some(k)) = (op, self.key_of(y.ty)) {
            self.takes_key(old, k);
        }
        let mut setup = vec![];
        let y = self.hold(y, &mut setup);
        let method = super::ops::op_name(op).1.replacen("__", "__i", 1);
        let all = if self.cxr().env.is_std { vec![] } else { self.held_with(&method, true) };
        let act = &mut |s: &mut Self, o: TExpr| {
            if !s.is_json(o.ty) {
                return s.method_call_typed(o, &method, vec![y.clone()], span);
            }
            let fits = s.can_be_any(y.ty);
            if !changes || plain || !fits {
                return s.binary(op, o, y.clone(), span);
            }
            let (sign, ..) = super::ops::op_name(op);
            let changed = s.method_call_typed(o.clone(), "__change", vec![str_lit(sign, span), y.clone()], span);
            let (first, changed) = s.temp("changed", changed);
            let other = s.binary(op, o.clone(), y.clone(), span);
            let other = s.coerce(other, o.ty, &Why::Value);
            let now = unwrap(changed.clone(), o.ty, false);
            block(vec![first], TExpr::new(TK::Cond(is_none(changed).boxed(), other.boxed(), now.boxed()), o.ty, span))
        };
        let x = if all.is_empty() { act(self, old.clone()) } else {
            self.by_thing(old.clone(), &all, Unfit::Attr(&method), true, span, act).unwrap_or(TExpr::error(span))
        };
        block(setup, x)
    }
}
