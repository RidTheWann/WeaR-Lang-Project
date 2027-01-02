//! `tok in OPS`, `OPS.get(tok)`, `OPS[tok]` where `tok` is a `Json` and the keys of `OPS` are texts: a value of another
//! kind is not among the keys. It is no mistake to ask for it, as in the list `[3, "+", 4]` of numbers and operators.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::*;
use wear_ir::{FloatKind, IntKind};
use wear_syntax::ast::{Expr, ExprKind};

impl<'a> Checker<'a> {
    /// The type of the keys of a dict, or of the elements of a set, a list or a tuple of any length, and whether they
    /// are found by their hash.
    fn key_type(&mut self, container: Ty) -> Option<(Ty, bool)> {
        match self.t.get(container) {
            TyK::Dict(k, _) | TyK::Set(k) => Some((k, true)),
            TyK::List(k) => Some((k, false)),
            _ => self.long_tuple(container).map(|t| (t, false)),
        }
    }

    /// A `Json` of type `x` can be looked for among keys of type `k`, which are of one kind.
    fn finds_any(&mut self, x: Ty, k: Ty) -> bool {
        let may_be_any = match self.t.get(x) {
            TyK::Optional(t) => self.is_json(t),
            _ => self.is_json(x),
        };
        may_be_any && self.one_kind(k)
    }

    /// The type of the keys is known, and it is no `Json` itself.
    fn one_kind(&mut self, k: Ty) -> bool {
        if self.cxr().env.is_std || self.strict || self.json_type().is_none() || self.is_json(k) {
            return false;
        }
        let unknown = self.t.open_var(k).is_some() && !self.t.open_lit(k);
        !unknown && !matches!(self.t.kind_ref(k), TyK::Optional(_) | TyK::NoneT | TyK::Error) && (self.t.open_lit(k) || self.can_be_any(k))
    }

    /// `x` as a key of type `k`, none if it is of another kind.
    fn key_like(&mut self, x: &TExpr, c: &TExpr, k: Ty, hashed: bool) -> TExpr {
        let span = x.span;
        let k = self.concrete(k);
        let Some(json) = self.json_type() else { return TExpr::error(span) };
        let x = self.coerce(x.clone(), json, &Why::Value);
        let x = if hashed { self.method_call_typed(x, "__as_key", vec![], span) } else { x };
        let reader = match self.t.get(k) {
            TyK::Str => "__str_key",
            TyK::Int(IntKind::I64) => "__int_key",
            TyK::Float(FloatKind::F64) => "__float_key",
            TyK::Bool => "__bool_key",
            _ => return self.json_call("__same_key", vec![c.clone(), x], span),
        };
        self.method_call_typed(x, reader, vec![], span)
    }

    /// `Cat in kinds` after `kinds.add(type(pet))` and `AREA[Circle]`: what `type(x)` gives is the name, and so are the
    /// keys of `AREA = {Circle: 3, Square: 4}`, see `kinds.rs`.
    pub(super) fn class_like(&mut self, x: TExpr, k: Ty) -> TExpr {
        let span = x.span;
        match self.t.get(x.ty) {
            TyK::Func(_, made) if self.is_class(made) && matches!(self.kind(k), TyK::Str) && !self.cxr().env.is_std => self.prelude_call("__kind_key", vec![x], span),
            _ => x,
        }
    }

    /// `(3, 4) in points` with `Point` objects and `Point(3, 4) in cells` with tuples: a named tuple is equal to the
    /// tuple with the same parts.
    pub(super) fn tuple_like(&mut self, x: TExpr, k: Ty) -> TExpr {
        let x = self.class_like(x, k);
        let parts = |s: &Self, t: Ty| if let TyK::Tuple(ts) = s.t.get(t) { Some(ts.to_vec()) } else { None };
        match (parts(self, x.ty), parts(self, k)) {
            (None, Some(ts)) if self.is_named_tuple(x.ty) => {
                let y = self.plain_tuple(x.clone());
                if parts(self, y.ty).is_some_and(|us| self.same_parts(&us, &ts)) { y } else { x }
            }
            (Some(ts), None) if self.is_named_tuple(k) && self.has_plain_eq(k) => {
                let all: Vec<Ty> = self.fields(k).into_iter().map(|f| f.1).collect();
                if !self.same_parts(&ts, &all) {
                    return x;
                }
                let span = x.span;
                let (first, x) = self.temp("x", x);
                let args = ts.iter().enumerate().map(|(i, t)| CallArg { name: None, value: Av::T(TExpr::new(TK::TupleField(x.clone().boxed(), i as u32), *t, span)) });
                let args = args.collect();
                let made = self.construct_from(k, args, span);
                block(vec![first], made)
            }
            _ => x,
        }
    }

    /// The named tuple compares its parts and nothing else.
    fn has_plain_eq(&mut self, k: Ty) -> bool {
        self.find_method(k, "__eq__", Some(1)).is_none_or(|(f, _)| {
            let def = self.d.func(f).def;
            self.is_implied(f) || def.span == def.name.span
        })
    }

    fn same_parts(&mut self, xs: &[Ty], ys: &[Ty]) -> bool {
        let int = |s: &Self, t: Ty| s.t.open_lit(t) || matches!(s.t.kind_ref(t), TyK::Int(IntKind::I64));
        xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| int(self, *x) && int(self, *y) || self.t.zonk(*x) == self.t.zonk(*y))
    }

    /// `tok in OPS`. `Err`: an ordinary test.
    pub(super) fn any_among(&mut self, x: TExpr, c: TExpr, span: Span) -> Result<TExpr, (TExpr, TExpr)> {
        let found = self.key_type(c.ty).or_else(|| Some((self.library_key(c.ty, "__contains__")?, true)));
        let x = if let Some((k, _)) = found { self.tuple_like(x, k) } else { x };
        let Some((k, hashed)) = found.filter(|(k, _)| self.finds_any(x.ty, *k)) else { return Err((x, c)) };
        let (mut setup, x) = self.hoist(x, "x");
        let (more, c) = if c.is_simple() { (vec![], c) } else { self.hoist(c, "c") };
        setup.extend(more);
        let key = self.key_like(&x, &c, k, hashed);
        let (st, key) = self.temp("key", key);
        let k = self.concrete(k);
        let found = self.contained(unwrap(key.clone(), k, false), c, span);
        setup.push(st);
        Ok(block(setup, and(not(is_none(key)), found)))
    }

    /// The type of the parameter of a method of a class of the library: `K` of `Counter[K]`.
    fn library_key(&mut self, ty: Ty, method: &str) -> Option<Ty> {
        let (f, owner) = self.find_method(ty, method, Some(1))?;
        let (def, module, is_std) = (self.d.func(f).def, self.d.func(f).module, self.d.func(f).is_std);
        let te = def.params.last().and_then(|p| p.ty.as_ref()).filter(|_| is_std && !self.is_json(ty))?;
        let env = self.owner_generics(f, owner);
        Some(self.lower_type_in(te, module, &env))
    }

    /// `OPS[tok]` and `del OPS[tok]`: what runs first, the dict and the key, after a `KeyError` if it cannot be there.
    pub(super) fn any_key(&mut self, d: TExpr, x: TExpr, k: Ty) -> (TBlock, TExpr, TExpr) {
        let span = x.span;
        let x = self.tuple_like(x, k);
        if !self.finds_any(x.ty, k) {
            return (vec![], d, x);
        }
        let (mut setup, d) = self.hoist(d, "d");
        let (more, x) = self.hoist(x, "x");
        setup.extend(more);
        let key = self.key_like(&x, &d, k, true);
        let (key, stop) = self.key_or(key, x, k, "__no_key", span);
        setup.extend(stop);
        (setup, d, key)
    }

    /// The key itself, and the statements that raise the error of `raise` if there is none.
    fn key_or(&mut self, key: TExpr, x: TExpr, k: Ty, raise: &str, span: Span) -> (TExpr, TBlock) {
        let (st, key) = self.temp("key", key);
        let json = self.json_type().unwrap_or(ERROR);
        let x = self.coerce(x, json, &Why::Value);
        let stop = TStmt { kind: TS::Expr(self.json_call(raise, vec![x], span)), span };
        let test = TStmt { kind: TS::If(is_none(key.clone()), vec![stop], vec![]), span };
        let k = self.concrete(k);
        (unwrap(key, k, false), vec![st, test])
    }

    /// `OPS.get(tok, 0)`, `seen.discard(tok)`, `names.index(tok)`. `Err`: an ordinary call.
    pub(super) fn any_key_call(
        &mut self,
        o: TExpr,
        name: &str,
        mut args: Vec<CallArg<'a>>,
        want: Option<Ty>,
        span: Span,
    ) -> Result<TExpr, (TExpr, Vec<CallArg<'a>>)> {
        let raise = match (self.t.get(o.ty), name, args.len()) {
            (TyK::Dict(..), "get", 1 | 2) | (TyK::Dict(..), "pop", 2) | (TyK::Set(_), "discard", 1) | (TyK::List(_), "count", 1) => "",
            (TyK::Dict(..), "pop", 1) | (TyK::Set(_), "remove", 1) => "__no_key",
            (TyK::List(_), "remove", 1) => "__not_to_remove",
            (TyK::List(_), "index", 1) => "__not_in_list",
            _ => return Err((o, args)),
        };
        let Some((k, hashed)) = self.key_type(o.ty) else { return Err((o, args)) };
        let may_be_json = |e: &Expr| matches!(e.kind, ExprKind::Name(_) | ExprKind::Attr { .. } | ExprKind::Index { .. } | ExprKind::Call { .. });
        if let (CallArg { name: None, value: Av::E(e @ Expr { kind: ExprKind::Tuple(_), .. }) }, true) = (&args[0], self.is_named_tuple(k)) {
            let x = self.value(e, None);
            args[0].value = Av::T(self.tuple_like(x, k));
            return Err((o, args));
        }
        let e = match args[0] {
            CallArg { name: None, value: Av::E(e) } if may_be_json(e) && args.iter().all(|a| a.name.is_none()) => e,
            _ => return Err((o, args)),
        };
        if !self.one_kind(k) {
            return Err((o, args));
        }
        let x = self.value(e, Some(k));
        if !self.finds_any(x.ty, k) {
            args[0].value = Av::T(self.tuple_like(x, k));
            return Err((o, args));
        }
        let (mut setup, o) = self.hoist(o, "o");
        let (more, x) = self.hoist(x, "x");
        setup.extend(more);
        let key = self.key_like(&x, &o, k, hashed);
        let k = self.concrete(k);
        if !raise.is_empty() {
            let (key, stop) = self.key_or(key, x, k, raise, span);
            setup.extend(stop);
            args[0].value = Av::T(key);
            let r = self.method_call(o, name, span, args, want, span);
            return Ok(block(setup, r));
        }
        let (st, key) = self.temp("key", key);
        setup.push(st);
        args[0].value = Av::T(unwrap(key.clone(), k, false));
        let default = args.get(1).cloned();
        let found = self.method_call(o, name, span, args, want, span);
        if matches!(found.kind, TK::Error) || self.is_mistake(&found) {
            return Ok(found);
        }
        if *self.t.kind_ref(found.ty) == TyK::Unit {
            setup.push(TStmt { kind: TS::If(is_none(key), vec![], vec![TStmt { kind: TS::Expr(found), span }]), span });
            return Ok(block(setup, TExpr::new(TK::Zero, UNIT, span)));
        }
        let other = match default {
            Some(d) => self.av(&d.value, Some(found.ty)),
            None if name == "count" => int_lit(0, span),
            None => TExpr::new(TK::None, NONE_T, span),
        };
        // `print(names.get(tok, tok))` has made a text of what was found, see `other_default`.
        let as_text = self.cxr().as_text == Some(span) && *self.t.kind_ref(found.ty) == TyK::Str;
        let other = if as_text { self.to_str(other) } else { self.coerce(other, found.ty, &Why::Value) };
        let ty = found.ty;
        Ok(block(setup, TExpr::new(TK::Cond(is_none(key).boxed(), other.boxed(), found.boxed()), ty, span)))
    }
}
