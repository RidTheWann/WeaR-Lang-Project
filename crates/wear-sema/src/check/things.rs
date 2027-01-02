//! Objects, sets and functions among values of any kind: `state = {"player": Player(), "level": 1, "on_win": cheer}`.
//!
//! In a `Json` they are a `_Held[T]` (`std/json.wr`). A look at the types with that name tells which kinds of values
//! the program puts into one, so `state["player"].hp` asks at run time for those that have a field `hp`. If one turns
//! up after a place that asked, everything is checked once more.
//!
//! A function becomes a closure that takes a list of values and a dict of named ones.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::lambdas::raw_function;
use super::spread::Shape;
use super::widen::MAX_PASSES;
use crate::attr_hooks::{hook, GET, HAS};
use super::*;
use wear_ir::{BinOp, Builtin};
use wear_syntax::ast::{Expr, ExprKind};

/// A function that gets into a `Json`.
#[derive(Clone)]
pub enum AnyFn<'a> {
    /// Named by the program.
    Expr(&'a Expr),
    /// A function value in a variable.
    Value(VarId),
    /// A function inside another one.
    Local(VarId),
    Method(VarId, Name),
}

/// What to say if the value in a `Json` is of another type: that it has no such attribute, or which type is needed.
#[derive(Clone, Copy)]
pub(super) enum Unfit<'n> {
    Attr(&'n str),
    Type(&'n str),
}

fn decorated(e: &Expr) -> Option<&Expr> {
    match &e.kind {
        ExprKind::Lambda { body: ast::LambdaBody::Expr(e), .. } => raw_function(e),
        _ => None,
    }
}

impl<'a> Checker<'a> {
    pub(super) fn json_entry(&self, name: &str) -> Option<&crate::decls::Entry> {
        let module = self.d.ty(self.d.json.iter().copied().flatten().next()?).module;
        self.d.scopes[module.0 as usize].get(name)
    }

    pub(super) fn held_type(&mut self, t: Ty) -> Option<Ty> {
        let held = self.json_entry("_Held")?.ty?;
        Some(self.t.mk(TyK::Nom(held, Rc::from([t]))))
    }

    /// The types of the values that the program puts into a `Json`, except for plain data.
    pub(super) fn held(&mut self) -> Vec<Ty> {
        self.asked_held = true;
        self.held_now()
    }

    fn held_now(&mut self) -> Vec<Ty> {
        if self.held_known.0 != self.t.count() {
            let all = self.find_held();
            self.held_known = (self.t.count(), all);
        }
        self.held_known.1.clone()
    }

    fn find_held(&mut self) -> Vec<Ty> {
        let Some(held) = self.json_entry("_Held").and_then(|e| e.ty) else { return vec![] };
        let mut out = vec![];
        for t in self.t.arguments_of(held) {
            // A `Json` in a `Json` is no kind of its own.
            if !self.is_json(t) && !out.contains(&t) {
                out.push(t);
            }
        }
        out
    }

    /// `dict(j)` and `{**j}` with a `Json` in `x`, which may be a dict with keys of any kind: a copy of that one.
    pub(super) fn copied_any_dict(&mut self, x: &TExpr) -> Option<TExpr> {
        if !self.is_json(x.ty) || !self.holds_any_keys() {
            return None;
        }
        Some(self.method_call_typed(x.clone(), "__copied_dict", vec![], x.span))
    }

    /// Something puts a dict whose keys are no texts into a value of any kind.
    pub(super) fn holds_any_keys(&mut self) -> bool {
        let any_keys = |s: &Self, t: Ty| matches!(s.t.kind_ref(t), &TyK::Dict(k, _) if *s.t.kind_ref(k) != TyK::Str);
        let env = &self.cxr().env;
        let mixes = !env.is_std && self.d.json[env.module.0 as usize].is_some();
        mixes && self.held().into_iter().any(|t| any_keys(self, t))
    }

    /// Something puts an object into a value of any kind.
    pub(super) fn holds_any(&mut self) -> bool {
        self.held().into_iter().any(|t| matches!(self.t.kind_ref(t), TyK::Nom(..)))
    }

    /// The program puts a generator, or an object that makes its elements when it is asked for them, into a value of any
    /// kind: then a loop over such a value goes step by step.
    pub(super) fn holds_steps(&mut self) -> bool {
        let found = self.held_now().into_iter().any(|t| {
            let t = self.concrete(t);
            !self.is_json(t) && self.is_lazy(t)
        });
        self.missed_steps |= !found;
        found
    }

    /// At the end of a pass. Some place would have found more now.
    pub(super) fn held_more(&mut self) -> bool {
        if std::mem::take(&mut self.missed_steps) && self.pass <= MAX_PASSES && self.holds_steps() {
            return true;
        }
        if !self.asked_held || self.pass > MAX_PASSES {
            return false;
        }
        let now = self.held().len();
        std::mem::replace(&mut self.held_before, now) != now
    }

    /// Values of this type can be among values of any kind.
    pub(super) fn can_be_any(&self, t: Ty) -> bool {
        if self.strict {
            return self.is_data(t);
        }
        match self.t.get(t) {
            TyK::Unit | TyK::Never | TyK::Error | TyK::Ptr | TyK::JsVal | TyK::Named(..) | TyK::Weak(_) | TyK::Step(_) => false,
            TyK::Optional(t) => self.can_be_any(t),
            _ => true,
        }
    }

    /// Two classes of the program that get a common base class, see `unite.rs`.
    pub(super) fn waits_for_base(&mut self, a: Ty, b: Ty) -> bool {
        let mut module = |t: Ty| {
            let t = match self.t.get(t) {
                TyK::Optional(t) => t,
                _ => t,
            };
            let top = self.top(t);
            match self.t.get(top) {
                TyK::Nom(d, args) if self.is_class(top) && args.is_empty() => Some(self.d.ty(d).module).filter(|m| !self.is_std_mod(*m)),
                _ => None,
            }
        };
        let (a, b) = (module(a), module(b));
        a.is_some() && a == b
    }

    /// The first class above a class, any other type itself.
    fn top(&mut self, t: Ty) -> Ty {
        let mut at = t;
        if self.is_class(t) {
            while let Some(b) = self.base_type(at) {
                at = self.real_type(b);
            }
        }
        self.t.zonk(at)
    }

    /// `__top(x)`: an object as one of the first class above its own.
    pub(super) fn as_top(&mut self, x: TExpr, span: Span) -> TExpr {
        let top = self.top(x.ty);
        self.coerce(TExpr { span, ..x }, top, &Why::Value)
    }

    /// The type as which a value of the type `t` is held, if there are any.
    pub(super) fn held_as(&mut self, t: Ty) -> Option<Ty> {
        let all = self.held();
        let t = self.t.zonk(t);
        if let Some(t) = all.iter().find(|h| **h == t) {
            return Some(*t);
        }
        if !self.is_class(t) {
            return None;
        }
        all.into_iter().find(|h| self.is_class(*h) && (self.upcast_path(t, *h).is_some() || self.sideways(*h, t).is_some()))
    }

    /// Like `held_as`. A function as a value of any kind may also take an object of a class that no such value has: that
    /// fails only if somebody calls it.
    pub(super) fn readable_as(&mut self, t: Ty) -> Option<Ty> {
        let called = self.any_body_in == Some(self.cur) && self.is_class(t);
        self.held_as(t).or_else(|| called.then(|| self.top(t)))
    }

    /// The value in `j` as a `t`, or an error at run time.
    pub(super) fn thing_as(&mut self, j: TExpr, t: Ty, unfit: Unfit) -> Option<TExpr> {
        let top = self.readable_as(t)?;
        let span = j.span;
        let owner = self.held_type(top)?;
        let get = self.static_method(owner, "__get__")?;
        let (name, wanted) = match unfit {
            Unfit::Attr(n) => (n, ""),
            Unfit::Type(t) => ("", t),
        };
        let texts = [str_lit(name, span), str_lit(wanted, span)];
        if self.t.zonk(t) == top {
            let [name, wanted] = texts;
            return Some(self.call_static(get, owner, vec![j, name, wanted], span));
        }
        let (s, j) = self.temp("j", j);
        let [name, wanted] = texts;
        let (s2, x) = {
            let x = self.call_static(get, owner, vec![j.clone(), name.clone(), wanted.clone()], span);
            self.temp("x", x)
        };
        let fits = TExpr::new(TK::IsInstance(x.clone().boxed(), t), BOOL, span);
        let check = self.json_call("__check_fit", vec![fits, j, name, wanted], span);
        let check = TStmt { kind: TS::Expr(check), span };
        Some(block(vec![s, s2, check], TExpr::new(TK::Downcast(x.boxed()), t, span)))
    }

    /// The same after a test has shown that it is one. The expression can stand in several places.
    pub(super) fn thing_unchecked(&mut self, j: TExpr, t: Ty) -> Option<TExpr> {
        let top = self.held_as(t)?;
        let span = j.span;
        let owner = self.held_type(top)?;
        let get = self.static_method(owner, "__get__")?;
        let x = self.call_static(get, owner, vec![j, str_lit("", span), str_lit("", span)], span);
        Some(if self.t.zonk(t) == top { x } else { TExpr::new(TK::Downcast(x.boxed()), t, span) })
    }

    fn static_method(&self, owner: Ty, name: &str) -> Option<FnId> {
        let &TyK::Nom(d, _) = self.t.kind_ref(owner) else { return None };
        self.d.ty(d).methods.get(name)?.first().copied()
    }

    pub(super) fn json_call(&mut self, name: &str, args: Vec<TExpr>, span: Span) -> TExpr {
        let fs = self.json_entry(name).map(|e| e.funcs.clone()).unwrap_or_default();
        let args = args.into_iter().map(|a| CallArg { name: None, value: Av::T(a) }).collect();
        self.call_fns(&fs, None, &[], args, None, span)
    }

    /// `isinstance(j, t)`
    pub(super) fn thing_is(&mut self, j: TExpr, t: Ty) -> TExpr {
        let span = j.span;
        let found = self.held_as(t).and_then(|top| Some((top, self.held_type(top)?)));
        let Some((top, owner)) = found else { return boolean(false, span) };
        let Some(f) = self.static_method(owner, "__in__") else { return boolean(false, span) };
        let x = self.call_static(f, owner, vec![j], span);
        if self.t.zonk(t) == top {
            return not(is_none(x));
        }
        let (s, x) = self.temp("x", x);
        let test = TExpr::new(TK::IsInstance(unwrap(x.clone(), top, false).boxed(), t), BOOL, span);
        block(vec![s], and(not(is_none(x)), test))
    }

    /// The type itself, or for a class whose type parameters are not said those that values of any kind can hold.
    pub(super) fn kinds_of(&mut self, t: Ty) -> Vec<Ty> {
        let TyK::Nom(d, args) = self.t.get(t) else { return vec![t] };
        if !args.iter().any(|a| self.t.has_vars(*a)) {
            return vec![t];
        }
        // What is looked for now may turn up later.
        self.held();
        self.t.instances_of(d).into_iter().filter(|t| self.held_as(*t).is_some()).collect()
    }

    /// `isinstance(j, Player)`; in the branch where it holds, `j` is one.
    pub(super) fn thing_test(&mut self, x: &TExpr, target: Ty, span: Span) -> Option<Cond> {
        let (ty, optional) = match self.t.get(x.ty) {
            TyK::Optional(t) => (t, true),
            _ => (x.ty, false),
        };
        if !self.is_json(ty) || self.is_json(target) || self.cxr().env.is_std {
            return None;
        }
        // `isinstance(x, Box)` with `class Box(Generic[T])`: there may be objects of `Box[int]` and of `Box[str]`.
        let all = self.kinds_of(target);
        let is = |s: &mut Self, j: TExpr| {
            let tests: Vec<TExpr> = all.iter().map(|t| s.thing_is(j.clone(), *t)).collect();
            tests.into_iter().reduce(or).unwrap_or_else(|| boolean(false, span))
        };
        let expr = if optional || all.len() > 1 {
            let (st, r) = self.hoist(x.clone(), "o");
            let test = is(self, if optional { unwrap(r.clone(), ty, false) } else { r.clone() });
            block(st, if optional { and(not(is_none(r)), test) } else { test })
        } else {
            is(self, x.clone())
        };
        let no = self.cxr().flow.clone();
        if let (Some(p), true) = (self.test_path(x), all.len() < 2 || optional) {
            self.set_narrow(p, if let [t] = all[..] { t } else if all.is_empty() { target } else { ty });
        }
        let yes = std::mem::take(self.flow());
        Some(Cond { expr: TExpr { span, ..expr }, yes, no, known: None })
    }

    /// The types among them that have an attribute: `T` itself or, where only some subclasses have it, those.
    pub(super) fn held_with(&mut self, name: &str, call: bool) -> Vec<Ty> {
        let asks = hook(GET, name);
        self.held_where(&mut |s, t| s.has_own(t, name, call) || s.find_method(t, &asks, Some(0)).is_some() || !call && s.has_class_variable(t, name))
    }

    /// `p.count` where `count` is a variable of the class of `p`
    fn has_class_variable(&self, t: Ty, name: &str) -> bool {
        let mut at = if let &TyK::Nom(d, _) = self.t.kind_ref(t) { Some(d) } else { None };
        while let Some(d) = at {
            let c = self.d.ty(d);
            if !self.is_std_mod(c.module) && c.consts.iter().any(|c| &*c.0 == name) {
                return true;
            }
            at = c.base_decl;
        }
        false
    }

    /// The type of an object or the classes below it that have the method `name`.
    pub(super) fn classes_with(&mut self, t: Ty, name: &str) -> Vec<Ty> {
        let mut out = vec![];
        self.nearest(t, &mut |s, t| s.has_own(t, name, true), &mut out);
        out
    }

    fn held_where(&mut self, fits: &mut dyn FnMut(&mut Self, Ty) -> bool) -> Vec<Ty> {
        let mut out = vec![];
        for t in self.held() {
            self.nearest(t, fits, &mut out);
        }
        out
    }

    fn nearest(&mut self, t: Ty, fits: &mut dyn FnMut(&mut Self, Ty) -> bool, out: &mut Vec<Ty>) {
        let mut todo = vec![t];
        while let Some(t) = todo.pop() {
            if fits(self, t) {
                if !out.contains(&t) {
                    out.push(t);
                }
            } else if self.is_class(t) {
                let &TyK::Nom(d, _) = self.t.kind_ref(t) else { continue };
                for c in self.d.real_children(d) {
                    if self.d.ty(c).generics.is_empty() {
                        let c = self.t.mk(TyK::Nom(c, Rc::from([])));
                        todo.push(c);
                    }
                }
            }
        }
    }

    /// Tests whether `j` is an object with the attribute, one for every class. What only all subclasses have does not
    /// belong to the class itself.
    pub(super) fn things_with(&mut self, j: &TExpr, name: &str) -> Vec<TExpr> {
        let declares = |s: &mut Self, t: Ty| s.field(t, name).is_some() || s.find_method(t, name, None).is_some_and(|f| !s.is_implied(f.0));
        let asks = hook(HAS, name);
        let all = self.held_where(&mut |s, t| declares(s, t) || s.find_method(t, &asks, Some(0)).is_some());
        let mut out = vec![];
        for t in all {
            let is = self.thing_is(j.clone(), t);
            if declares(self, t) {
                out.push(is);
            } else if let Some(o) = self.thing_as(j.clone(), t, Unfit::Attr(name)) {
                // `__getattr__` of the class decides.
                let has = self.method_call_typed(o, &asks, vec![], j.span);
                out.push(and(is, has));
            }
        }
        out
    }

    fn has_own(&mut self, t: Ty, name: &str, call: bool) -> bool {
        if matches!(self.t.kind_ref(t), &TyK::Nom(d, _) if self.d.ty(d).kind == TypeKind::Enum && !call && matches!(name, "name" | "value")) {
            return true;
        }
        // The base class that two classes of the program got from the compiler has no methods of its own.
        let hidden = matches!(self.t.kind_ref(t), &TyK::Nom(d, _) if self.d.ty(d).name.contains(" | "));
        self.field(t, name).is_some()
            || self.find_method(t, name, None).is_some()
            || self.implied_method(t, &format!("{}{name}", crate::implied::GET)).is_some()
            || call && !hidden && self.each_below_has(t, name)
    }

    /// `state["player"].hp`. None: nothing that a `Json` can hold has such a field.
    pub(super) fn thing_field(&mut self, j: &TExpr, name: &ast::Ident, span: Span, want: Option<Ty>) -> Option<TExpr> {
        if self.cxr().env.is_std {
            return None;
        }
        self.class_value_attr(j, name, span, want).or_else(|| self.object_field(j, name, span, want))
    }

    pub(super) fn object_field(&mut self, j: &TExpr, name: &ast::Ident, span: Span, want: Option<Ty>) -> Option<TExpr> {
        let all = self.held_with(&name.name, false);
        // `max(j["sizes"], key=j["sizes"].get)`: what `j` is counts when the function is called.
        let has_field = |c: &mut Self, t: Ty| c.field(t, &name.name).is_some() || c.getter(t, &name.name).is_some();
        if self.is_data_method(j, &name.name) && !all.iter().any(|t| has_field(self, *t)) {
            return Some(self.method_value(j.clone(), name, span, want));
        }
        if let [t] = all[..] {
            let o = self.thing_as(j.clone(), t, Unfit::Attr(&name.name))?;
            return Some(self.field_of(o, name, span, want));
        }
        self.by_thing(j.clone(), &all, Unfit::Attr(&name.name), false, span, &mut |s, o| {
            let x = s.field_of(o, name, span, None);
            s.rvalue(x)
        })
    }

    /// A text, list, set or dict in a `Json` has this method.
    fn is_data_method(&mut self, j: &TExpr, name: &str) -> bool {
        self.find_method(j.ty, name, None).is_some() || self.json_inside(j, name).is_some()
    }

    /// `state["player"].hit(3)`, `j.items()`. None: it is a method of plain data, or nothing has it.
    pub(super) fn thing_method(&mut self, j: &TExpr, name: &str, at: Span, args: &mut Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> Option<TExpr> {
        if std::mem::take(&mut self.plain_json) || self.cxr().env.is_std || (name.starts_with("__") && !matches!(name, "__call__" | "__getitem__" | "__setitem__" | "__delitem__" | "__neg__")) {
            return None;
        }
        self.class_value_call(j, name, at, args, want, span).or_else(|| self.object_method(j, name, at, args, want, span))
    }

    pub(super) fn object_method(&mut self, j: &TExpr, name: &str, at: Span, args: &mut Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> Option<TExpr> {
        let all = self.held_with(name, true);
        if all.is_empty() {
            return None;
        }
        let plain = name != "__call__" && self.is_data_method(j, name);
        if let ([t], false) = (&all[..], plain || name == "__call__") {
            let o = self.thing_as(j.clone(), *t, Unfit::Attr(name))?;
            return Some(self.method_call(o, name, at, std::mem::take(args), want, span));
        }
        let (first, j) = self.temp("j", j.clone());
        let mut setup = vec![first];
        let held: Vec<CallArg<'a>> = std::mem::take(args)
            .into_iter()
            .map(|a| {
                let value = match a.value {
                    Av::E(e) if !matches!(e.kind, ExprKind::Lambda { .. } | ExprKind::None | ExprKind::Int(_) | ExprKind::List(_) | ExprKind::Dict(_) | ExprKind::Name(_)) => {
                        let x = self.value(e, None);
                        Av::T(self.hold(x, &mut setup))
                    }
                    Av::T(x) if !x.is_literal() => Av::T(self.hold(x, &mut setup)),
                    v => v,
                };
                CallArg { name: a.name, value }
            })
            .collect();
        let r = self.by_thing(j, &all, Unfit::Attr(name), plain || name == "__call__", span, &mut |s, o| {
            if s.is_json(o.ty) {
                if name == "__call__" {
                    return s.run_any(o, held.clone(), span);
                }
                let before = std::mem::replace(&mut s.plain_json, true);
                let x = s.method_call(o, name, at, held.clone(), want, span);
                s.plain_json = before;
                return x;
            }
            s.method_call(o, name, at, held.clone(), want, span)
        })?;
        Some(block(setup, r))
    }

    /// Asks which of the types `all` the value in `j` has and does `act` with it. `plain`: if none of them, with `j` itself.
    pub(super) fn by_thing(&mut self, j: TExpr, all: &[Ty], unfit: Unfit, plain: bool, span: Span, act: &mut dyn FnMut(&mut Self, TExpr) -> TExpr) -> Option<TExpr> {
        if all.is_empty() {
            return None;
        }
        let (first, j) = self.temp("j", j);
        let mut parts: Vec<(TExpr, TExpr)> = vec![];
        let mut failed = None;
        for (i, t) in all.iter().map(|t| Some(*t)).chain(plain.then_some(None)).enumerate() {
            let before = self.moment();
            let test = match t {
                Some(t) => self.thing_is(j.clone(), t),
                None => boolean(true, span),
            };
            let o = match t {
                Some(t) => self.thing_as(j.clone(), t, unfit)?,
                None => j.clone(),
            };
            let x = act(self, o);
            // `append` of one type may not take what the other one does.
            let more = i + 1 < all.len() + usize::from(plain) || !parts.is_empty();
            if more && self.failed_since(&before) {
                failed.get_or_insert_with(|| self.cxr().diags[before.2..].to_vec());
                self.go_back(&before);
                continue;
            }
            parts.push((test, x));
        }
        if parts.is_empty() {
            self.cx().diags.extend(failed.unwrap_or_default());
            return Some(TExpr::error(span));
        }
        let x = self.first_fit(parts, span)?;
        Some(block(vec![first], x))
    }

    /// What was checked since then has errors, or a function that it calls.
    pub(super) fn failed_since(&self, before: &(Snapshot, Flow, usize)) -> bool {
        let new = self.insts.iter().skip(before.0.insts);
        self.cxr().diags[before.2..].iter().chain(new.flat_map(|i| &i.diags)).any(Diag::is_error)
    }

    /// The value of the first pair whose test holds; that of the last one if there is none.
    fn first_fit(&mut self, mut parts: Vec<(TExpr, TExpr)>, span: Span) -> Option<TExpr> {
        if parts.iter().any(|p| matches!(p.1.kind, TK::Error) || self.is_mistake(&p.1)) {
            return parts.into_iter().map(|p| p.1).find(|x| matches!(x.kind, TK::Error) || self.is_mistake(x));
        }
        let functions = parts.len() > 1 && parts.iter().any(|p| matches!(self.t.kind_ref(p.1.ty), TyK::Func(..)));
        let units = parts.iter().filter(|p| matches!(self.t.kind_ref(p.1.ty), TyK::Unit | TyK::Never)).count();
        let ty = if units == parts.len() {
            UNIT
        } else if functions {
            self.json_type()?
        } else {
            let json = self.json_type()?;
            // `j.get("a")` gives a `Json?`, that of a `Counter` an `int?`.
            let any = |c: &Self, t: Ty| c.is_json(t) || matches!(c.t.kind_ref(t), &TyK::Optional(t) if c.is_json(t));
            let mut ty = None;
            for (_, x) in &parts {
                let t = if *self.t.kind_ref(x.ty) == TyK::Unit { NONE_T } else { self.settle(x.ty) };
                ty = Some(match ty {
                    None => t,
                    Some(c) if any(self, c) || any(self, t) => json,
                    Some(c) => self.join_types(c, t).unwrap_or(json),
                });
            }
            ty.unwrap_or(UNIT)
        };
        let (_, last) = parts.pop()?;
        if ty == UNIT {
            let run = |x: TExpr| vec![TStmt { kind: TS::Expr(x), span }];
            let all = parts.into_iter().rev().fold(run(last), |rest, (t, x)| vec![TStmt { kind: TS::If(t, run(x), rest), span }]);
            return Some(block(all, TExpr::new(TK::Zero, UNIT, span)));
        }
        let value = |s: &mut Self, x: TExpr| {
            if *s.t.kind_ref(x.ty) == TyK::Unit {
                let none = s.coerce(TExpr::new(TK::None, NONE_T, span), ty, &Why::Value);
                return block(vec![TStmt { kind: TS::Expr(x), span }], none);
            }
            s.coerce(x, ty, &Why::Value)
        };
        let mut r = value(self, last);
        for (t, x) in parts.into_iter().rev() {
            let x = value(self, x);
            r = TExpr::new(TK::Cond(t.boxed(), x.boxed(), r.boxed()), ty, span);
        }
        Some(r)
    }

    /// The types to ask for in `state["player"].hp = 3`; None if `o` is no `Json` or nothing has such a field.
    pub(super) fn things_to_set(&mut self, o: &TExpr, name: &str) -> Option<Vec<Ty>> {
        if !self.is_json(o.ty) || self.cxr().env.is_std {
            return None;
        }
        Some(self.held_where(&mut |s, t| s.has_own(t, name, false))).filter(|all| !all.is_empty())
    }

    /// In `std/json.wr` an operator means the data. The rest of the library adds up objects, too: `accumulate(rows)`.
    fn in_json(&self) -> bool {
        let env = &self.cxr().env;
        env.is_std
            && self.json_entry("_Held").and_then(|e| e.ty).is_some_and(|d| self.d.ty(d).module == env.module)
            && !matches!(self.insts[self.cxr().inst.ix()].kind, InstKind::Fn(f) if self.d.func(f).name().starts_with("__any_"))
    }

    /// `row["price"] * row["n"]`, `today - row["when"]`: the operator of the object that the `Json` holds.
    pub(super) fn thing_binary(&mut self, op: ast::BinOp, a: &TExpr, b: &TExpr, span: Span) -> Option<TExpr> {
        let any = self.is_json(a.ty) || self.is_json(b.ty);
        if std::mem::take(&mut self.plain_json) || !any || self.strict || self.in_json() {
            return None;
        }
        let (sign, method, reflected) = super::ops::op_name(op);
        let has = |s: &mut Self, t: Ty, m: &str| s.find_method(t, m, Some(1)).is_some();
        let with = |s: &mut Self, x: &TExpr, m: &str| -> Vec<Ty> {
            let all = if s.is_json(x.ty) { s.held() } else { vec![] };
            // `Json.__or__` itself knows dicts.
            all.into_iter().filter(|t| !matches!(s.t.kind_ref(*t), TyK::Dict(..)) && has(s, *t, m)).collect()
        };
        let (left, right) = (with(self, a, method), with(self, b, reflected));
        let typed = !self.is_json(a.ty) && !matches!(self.t.kind_ref(a.ty), TyK::List(_) | TyK::Dict(..)) && has(self, a.ty, method);
        // `total * x` with a `Fraction` in `x`
        let typed_right = self.is_json(a.ty) && matches!(self.t.kind_ref(b.ty), TyK::Nom(..)) && !self.is_json(b.ty) && has(self, b.ty, reflected);
        if left.is_empty() && right.is_empty() && !typed_right && (!typed || self.held().is_empty()) {
            return None;
        }
        let (mut setup, a) = self.hoist(a.clone(), "a");
        let (more, b) = self.hoist(b.clone(), "b");
        setup.extend(more);
        let mut parts = vec![];
        let yes = boolean(true, span);
        for t in left {
            let test = self.thing_is(a.clone(), t);
            let x = self.thing_as(a.clone(), t, Unfit::Type(""))?;
            self.pairs(op, [x, b.clone()], 1, method, test, &mut parts, span);
        }
        if typed {
            self.pairs(op, [a.clone(), b.clone()], 1, method, yes, &mut parts, span);
        }
        for t in right {
            let test = self.thing_is(b.clone(), t);
            let y = self.thing_as(b.clone(), t, Unfit::Type(""))?;
            self.pairs(op, [a.clone(), y], 0, reflected, test, &mut parts, span);
        }
        if typed_right {
            self.pairs(op, [a.clone(), b.clone()], 0, reflected, boolean(true, span), &mut parts, span);
        }
        let json = self.json_type()?;
        let plain = |s: &Self, x: &TExpr| s.is_json(x.ty) || s.is_data(x.ty) || matches!(s.t.kind_ref(x.ty), TyK::Set(_));
        let last = if plain(self, &a) && plain(self, &b) {
            self.plain_json = true;
            let [a, b] = [a, b].map(|x| self.coerce(x, json, &Why::Value));
            self.binary(op, a, b, span)
        } else {
            let sign = if op == ast::BinOp::FloorDiv { "//" } else { sign };
            let [a, b] = [a, b].map(|x| self.coerce(x, json, &Why::Value));
            self.json_call("__no_operator", vec![str_lit(sign, span), a, b], span)
        };
        self.plain_json = false;
        parts.push((boolean(true, span), last));
        let x = self.first_fit(parts, span)?;
        Some(block(setup, x))
    }

    /// `ab[0] op ab[1]` where `ab[i]` may be a `Json`: one pair for every kind of value that the method of the other one takes.
    #[allow(clippy::too_many_arguments)]
    fn pairs(&mut self, op: ast::BinOp, ab: [TExpr; 2], i: usize, method: &str, test: TExpr, parts: &mut Vec<(TExpr, TExpr)>, span: Span) {
        let (own, x) = (ab[1 - i].clone(), ab[i].clone());
        let mut kinds = vec![];
        let of_program = matches!(self.t.kind_ref(own.ty), &TyK::Nom(d, _) if !self.is_std_mod(self.d.ty(d).module));
        if !self.is_json(x.ty) || of_program && self.accepts(own.ty, method, &x) {
            kinds.push((None, x));
        } else {
            for (kind, reader) in [("int", "__as_int"), ("float", "__as_float"), ("str", "__as_str")] {
                let is = self.method_call_typed(x.clone(), "__has_kind", vec![str_lit(kind, span)], span);
                let x = self.method_call_typed(x.clone(), reader, vec![], span);
                kinds.push((Some(is), x));
            }
            for t in self.held() {
                let is = self.thing_is(x.clone(), t);
                kinds.extend(self.thing_as(x.clone(), t, Unfit::Type("")).map(|x| (Some(is), x)));
            }
        }
        for (is, x) in kinds {
            if !self.accepts(own.ty, method, &x) {
                continue;
            }
            let before = self.moment();
            let mut ab = ab.clone();
            let any = self.is_json(x.ty);
            ab[i] = x;
            let [a, b] = ab;
            let r = match any {
                true => self.method_call_typed(own.clone(), method, vec![if i == 0 { a } else { b }], span),
                false => self.binary(op, a, b, span),
            };
            if self.is_mistake(&r) || self.failed_since(&before) {
                self.go_back(&before);
                continue;
            }
            let test = match is {
                Some(is) => and(test.clone(), is),
                None => test.clone(),
            };
            parts.push((test, r));
        }
    }

    /// `defaultdict(list)` among values of any kind: what nobody knows about its keys and elements may be anything, too.
    pub(super) fn any_parts(&mut self, t: Ty, json: Ty) {
        let parts = match self.t.get(t) {
            TyK::List(a) | TyK::Set(a) | TyK::Optional(a) => vec![a],
            TyK::Dict(k, v) => {
                if self.t.open_var(k).is_some() && !self.t.open_lit(k) {
                    self.t.unify(k, STR);
                }
                vec![k, v]
            }
            TyK::Nom(_, args) => args.to_vec(),
            _ => return,
        };
        for p in parts {
            if self.t.open_var(p).is_some() {
                if !self.t.open_lit(p) {
                    self.t.unify(p, json);
                }
            } else {
                self.any_parts(p, json);
            }
        }
    }

    // ---------------------------------------------------------------- functions

    /// `state["on_win"](3, loud=True)`
    pub(super) fn run_any(&mut self, j: TExpr, args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let Some(json) = self.json_type() else { return TExpr::error(span) };
        let (named, plain): (Vec<_>, Vec<_>) = args.into_iter().partition(|a| a.name.is_some());
        let list = if plain.is_empty() {
            let ty = self.t.list(json);
            TExpr::new(TK::ListLit(vec![]), ty, span)
        } else {
            self.pack(Self::arg_pieces(plain), Some(json), span)
        };
        let ty = self.t.dict(STR, json);
        // In the order of the call.
        let mut parts: Vec<TExpr> = vec![];
        let mut items = vec![];
        for a in named {
            let Some(n) = a.name else { continue };
            if a.is_named_rest() {
                let Av::T(d) = a.value else { continue };
                let d = self.coerce(d, json, &Why::Value);
                if !items.is_empty() || parts.is_empty() {
                    parts.push(TExpr::new(TK::DictLit(std::mem::take(&mut items)), ty, span));
                }
                parts.push(self.method_call_typed(d, "as_dict", vec![], span));
                continue;
            }
            let x = self.av(&a.value, Some(json));
            let x = self.coerce(x, json, &Why::Value);
            items.push((str_lit(&n.name, n.span), x));
        }
        if !items.is_empty() || parts.is_empty() {
            parts.push(TExpr::new(TK::DictLit(items), ty, span));
        }
        let first = parts.remove(0);
        let names = parts.into_iter().fold(first, |names, m| self.method_call_typed(names, "__or__", vec![m], span));
        self.after_call();
        self.method_call_typed(j, "__run__", vec![list, names], span)
    }

    /// The function `src` as a `Json`.
    pub(super) fn any_function(&mut self, src: LamSrc<'a>, span: Span) -> Option<TExpr> {
        let json = self.json_type()?;
        let f = match src {
            LamSrc::Name(e) => AnyFn::Expr(e),
            LamSrc::Method(v, name) => AnyFn::Method(v, name),
            LamSrc::Any(f) => f,
            LamSrc::Lambda { body: ast::LambdaBody::Expr(e), .. } if raw_function(e).is_some() => AnyFn::Expr(raw_function(e)?),
            src => {
                let params = match &src {
                    LamSrc::Lambda { params, .. } => params.iter().filter(|p| p.default.is_none() && !p.star).count(),
                    LamSrc::Def(d) => d.params.len(),
                    _ => return None,
                };
                let r = self.t.fresh();
                let hint = self.t.func(vec![json; params], r);
                let f = self.lambda(src, Some(hint), span);
                return self.function_value(f, span);
            }
        };
        let name = match self.name_after(&f, span) {
            Some(name) => name,
            None => str_lit(&self.any_name(&f), span),
        };
        if let AnyFn::Expr(e) = f {
            self.note_class_value(e);
        }
        let f = self.any_closure(f, span)?;
        Some(self.json_call("__function", vec![name, f], span))
    }

    /// The type of a function or a class as a value if functions are values of any kind.
    pub(super) fn any_kind_of_function(&mut self, e: &'a Expr) -> Option<Ty> {
        if let Some(json) = self.any_part(e) {
            return Some(json);
        }
        if !self.any_functions {
            self.wants_callables |= !self.wants_callables && !self.strict && !self.cxr().env.is_std && self.is_function_name(e);
            return None;
        }
        if !self.cxr().env.is_std && self.names_method(e) {
            return self.program_json();
        }
        self.function_as_any(e)
    }

    /// The function `e` in a literal is a value of any kind, see `tables.rs`.
    pub(super) fn any_part(&mut self, e: &'a Expr) -> Option<Ty> {
        if self.any_parts.contains(&e.span) { self.program_json() } else { None }
    }

    pub(super) fn function_as_any(&mut self, e: &'a Expr) -> Option<Ty> {
        // What a decorator gets for a function without types.
        let e = decorated(e).unwrap_or(e);
        if self.cxr().env.is_std || !self.is_function_name(e) {
            return None;
        }
        self.program_json()
    }

    /// The type of a parameter that uses the names or the number of the parameters of the function that it gets.
    pub(super) fn named_param(&mut self, p: &wear_syntax::ast::Param, e: &'a Expr) -> Option<Ty> {
        if !self.named_params.contains(&p.name.span) {
            return None;
        }
        if matches!(e.kind, ExprKind::Lambda { .. }) || self.names_method(e) { self.program_json() } else { self.function_as_any(e) }
    }

    /// `player.hit` as a value
    pub(super) fn names_method(&mut self, e: &'a Expr) -> bool {
        let ExprKind::Attr { obj, name, .. } = &e.kind else { return false };
        if self.static_entry(obj).is_some() {
            return false;
        }
        let before = self.moment();
        let ty = self.value(obj, None).ty;
        let ty = self.concrete(ty);
        let found = self.find_method(ty, &name.name, None).is_some();
        self.go_back(&before);
        found
    }

    /// The name of a function or a class.
    fn is_function_name(&mut self, e: &'a Expr) -> bool {
        if !matches!(e.kind, ExprKind::Name(_) | ExprKind::Attr { .. }) {
            return false;
        }
        if let ExprKind::Name(n) = &e.kind {
            if matches!(self.resolve(n), super::exprs::Res::Var(v) if self.cxr().vars[v.ix()].def.is_some()) {
                return true;
            }
        }
        self.any_params(&AnyFn::Expr(e)).is_some() || self.static_entry(e).is_some_and(|en| en.var.is_none() && (en.ty.is_some() || en.builtin.is_some() || !en.funcs.is_empty()))
    }

    /// `f(*xs, **options)` with a list and a dict: only the running program can tell which parameter gets what.
    pub(super) fn needs_all_params(&self, args: &[CallArg<'a>]) -> bool {
        let dicts = args.iter().filter(|a| a.is_named_rest()).count();
        let lists = args.iter().any(|a| a.name.is_none() && matches!(a.value, Av::Rest(..)));
        !self.strict && !self.cxr().env.is_std && (dicts > 1 || dicts == 1 && lists)
    }

    pub(super) fn function_for_all(&mut self, callee: &'a Expr, args: &[CallArg<'a>]) -> Option<Ty> {
        if self.needs_all_params(args) { self.function_as_any(callee) } else { None }
    }

    /// `Json`, if the module that is being checked knows it.
    pub(super) fn program_json(&mut self) -> Option<Ty> {
        let m = self.cxr().env.module;
        if self.d.json[m.0 as usize].is_none() {
            self.wants_mix.insert(m);
            self.mix_anyway = true;
            return None;
        }
        self.json_type()
    }

    /// The names and the default values of the parameters of the function `f` matter here, but its type does not tell them.
    pub(super) fn note_lost_names(&mut self, f: &TExpr) {
        if self.cxr().env.is_std || self.strict {
            return;
        }
        if let TK::Var(v) = &f.kind {
            let v = &self.cxr().vars[v.ix()];
            if v.kind == VarKind::Param {
                let at = v.span;
                self.loses_names.insert(at);
                if !self.is_own_param(at) {
                    self.note_unsure_count(f);
                }
                return;
            }
        }
        self.wants_any_functions = true;
    }

    /// Of the function that is being checked, not of one inside it.
    fn is_own_param(&self, at: Span) -> bool {
        matches!(self.insts[self.cxr().inst.ix()].kind, InstKind::Fn(f) if self.d.func(f).def.params.iter().any(|p| p.name.span == at))
    }

    /// `f(*args)` with a list: if some function among the values has default values, its type does not tell how many it takes.
    pub(super) fn note_unsure_count(&mut self, f: &TExpr) {
        if self.cxr().env.is_std || self.strict {
            return;
        }
        let param = match &f.kind {
            TK::Var(v) => Some(&self.cxr().vars[v.ix()]).filter(|v| v.kind == VarKind::Param).map(|v| v.span).filter(|at| self.is_own_param(*at)),
            _ => None,
        };
        self.unsure_counts.push((param, f.ty));
        // `log=print`, and no call before this one tells how many arguments it gets.
        if self.open_count(f.ty) {
            self.some_arity.push(f.ty);
        }
    }

    /// Calls with a list of arguments that may call a function with default values: another attempt with functions as
    /// values of any kind could help.
    pub fn judge_unsure_counts(&mut self) -> bool {
        let several: HashSet<Ty> = self.some_arity.iter().map(|t| self.t.zonk(*t)).collect();
        let mut any = false;
        for (param, ty) in std::mem::take(&mut self.unsure_counts) {
            if several.contains(&self.t.zonk(ty)) {
                any = true;
                match param {
                    // `call(make(), 1, 2)` where `make` returns a function: only its type gets to `call`.
                    Some(at) if !self.named_params.contains(&at) => drop(self.loses_names.insert(at)),
                    _ => self.wants_any_functions = true,
                }
            }
        }
        any
    }

    /// The wrapper of a decorated function, or what makes it: `w`, `timer.add(add.raw)`
    pub(super) fn keeps_type(&self, x: &TExpr) -> bool {
        let keeps = |d: &wear_syntax::ast::FuncDef| crate::decls::has_mark(d, crate::decls::KEEPS_TYPES);
        let var = |v: VarId| self.cxr().vars[v.ix()].def.is_some_and(keeps);
        match &x.kind {
            TK::Var(v) => var(*v),
            TK::CallClosure(f, _) => matches!(f.kind, TK::Var(v) if var(v)),
            TK::Call(i, _) => matches!(self.insts[i.ix()].kind, InstKind::Fn(f) if keeps(self.d.func(f).def)),
            TK::Block(_, x) => self.keeps_type(x),
            _ => false,
        }
    }

    /// `f = g = add`: the variable in between must not lose what only the function itself tells.
    pub(super) fn any_function_part(&mut self, x: TExpr) -> TExpr {
        if !self.any_functions || self.cxr().env.is_std || !matches!(self.t.kind_ref(x.ty), TyK::Func(..)) || self.keeps_type(&x) {
            return x;
        }
        let span = x.span;
        match self.program_json() {
            Some(json) => self.function_value(x.clone(), span).map_or(x, |y| TExpr { ty: json, ..y }),
            None => x,
        }
    }

    /// `d.get("run") or start`, where nobody knows what the dict `d` holds: another dict may have a function of another
    /// kind. `other`: type of the value that stands in the same place.
    pub(super) fn function_beside(&mut self, x: TExpr, other: Ty) -> TExpr {
        if self.t.open_var(other).is_some() { self.any_function_part(x) } else { x }
    }

    /// A function value as a `Json`.
    pub(super) fn function_value(&mut self, f: TExpr, span: Span) -> Option<TExpr> {
        // The function itself tells more than its type: names and defaults.
        match f.kind {
            TK::Lambda(id) => {
                if let src @ (LamSrc::Name(_) | LamSrc::Method(..)) = &self.lambdas[id.ix()].src {
                    let src = src.clone();
                    return self.any_function(src, span);
                }
            }
            TK::Block(ss, x) if matches!(x.kind, TK::Lambda(_)) => {
                let x = self.function_value(*x, span)?;
                return Some(block(ss, x));
            }
            _ => {}
        }
        if let TK::Var(v) = f.kind {
            if self.cxr().vars[v.ix()].def.is_some() {
                return self.any_function(LamSrc::Any(AnyFn::Local(v)), span);
            }
        }
        self.note_lost_names(&f);
        self.note_class_type(&f);
        let json = self.json_type()?;
        if let TyK::Func(ps, _) = self.t.get(f.ty) {
            for p in ps.iter() {
                if self.t.open_var(*p).is_some() {
                    self.t.unify(*p, json);
                }
            }
        }
        // A variable of its own: `row = [f, 1]` keeps the function if `f` gets another one later.
        let (st, f) = self.temp("f", f);
        let first = vec![st];
        let name = self.prelude_call("__fn_short_name", vec![f.clone()], span);
        let TK::Var(v) = f.kind else { return None };
        let run = self.any_closure(AnyFn::Value(v), span)?;
        let r = self.json_call("__function", vec![name, run], span);
        Some(block(first, r))
    }

    fn any_closure(&mut self, f: AnyFn<'a>, span: Span) -> Option<TExpr> {
        let json = self.json_type()?;
        // It may be called with names that the parser has dropped.
        let open = self.loaded.drops_names && self.any_params(&f).is_some_and(|ps| ps.iter().any(|p| p.star) && !ps.iter().any(|p| p.rest));
        self.wants_names |= open;
        let (list, dict) = (self.t.list(json), self.t.dict(STR, json));
        let ty = self.t.func(vec![list, dict], json);
        Some(self.lambda(LamSrc::Any(f), Some(ty), span))
    }

    /// The name of a local function with `@wraps(f)`, where `f` is a function value.
    fn name_after(&mut self, f: &AnyFn<'a>, span: Span) -> Option<TExpr> {
        let v = match f {
            AnyFn::Local(v) => *v,
            AnyFn::Expr(Expr { kind: ExprKind::Name(n), .. }) => match self.resolve(n) {
                Res::Var(v) => v,
                _ => return None,
            },
            _ => return None,
        };
        let def = self.cxr().vars[v.ix()].def?;
        if let Res::Var(name) = self.resolve(&super::calls::wrapped_text(def)) {
            return Some(self.read_var(name, span, false));
        }
        let Res::Var(of) = self.resolve(crate::decls::wrapped_name(def)?) else { return None };
        if !matches!(self.t.kind_ref(self.var_ty(of)), TyK::Func(..)) {
            return None;
        }
        let of = self.read_var(of, span, false);
        Some(self.prelude_call("__fn_short_name", vec![of], span))
    }

    fn any_name(&self, f: &AnyFn<'a>) -> String {
        match f {
            AnyFn::Expr(e) => {
                let own = match &e.kind {
                    ExprKind::Name(n) => match self.resolve(n) {
                        Res::Fn(f) => Some(self.d.func(f).def),
                        Res::Var(v) => self.cxr().vars[v.ix()].def,
                        Res::Entry(en) if en.var.is_none() => en.funcs.first().map(|f| self.d.func(*f).def),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(m) = own.filter(|d| crate::decls::called_mark(d).is_some()) {
                    return crate::decls::short_name(m);
                }
                let name = super::calls::callee_name(e);
                let name = name.strip_suffix(".raw").or(name.strip_suffix(".none")).unwrap_or(&name);
                let name = name.split(crate::rebind::MARK).next().unwrap_or_default();
                crate::star_lambdas::shown(name.rsplit('.').next().unwrap_or_default()).to_string()
            }
            AnyFn::Value(_) => "function".into(),
            AnyFn::Local(v) => self.cxr().vars[v.ix()].def.map_or(String::new(), crate::decls::short_name),
            AnyFn::Method(_, n) => n.to_string(),
        }
    }

    fn names_class(&self, f: &AnyFn<'a>) -> bool {
        let AnyFn::Expr(e) = f else { return false };
        self.static_entry(e).is_some_and(|en| en.ty.is_some())
    }

    /// `ValueError`: it takes any values, but none with names.
    fn names_error(&mut self, f: &AnyFn<'a>) -> bool {
        let AnyFn::Expr(e) = f else { return false };
        let Some(d) = self.static_entry(e).and_then(|en| en.ty).filter(|d| self.d.ty(*d).generics.is_empty()) else { return false };
        let ty = self.t.mk(TyK::Nom(d, Rc::from([])));
        self.takes_anything(ty)
    }

    /// The fields of a data class whose objects the compiler makes without an `__init__`.
    fn data_params(&mut self, d: DeclId, span: Span) -> Option<Vec<Shape<'a>>> {
        if !self.d.is_method(d, "__is_data") {
            return None;
        }
        let ty = self.open_type(d, None, span);
        let (all, known) = (self.fields(ty), self.data_fields(ty));
        let shape = |(i, f): (usize, &(Name, Ty))| {
            let name: Name = crate::attr_props::shown(&f.0).into();
            known.iter().any(|k| k.0 == name).then(|| Shape::plain(name, self.has_default(ty, i as u32)))
        };
        Some(all.iter().enumerate().filter_map(shape).collect())
    }

    /// The names of the parameters if the program declares the function: `None` stands for `*args`.
    pub(super) fn any_params(&mut self, f: &AnyFn<'a>) -> Option<Vec<Shape<'a>>> {
        let (id, skip) = match f {
            AnyFn::Value(_) => return None,
            AnyFn::Local(v) => return self.cxr().vars[v.ix()].def.map(|d| Shape::of(&d.params)),
            AnyFn::Method(v, name) => {
                let ty = self.var_ty(*v);
                (self.find_method(ty, name, None)?.0, true)
            }
            _ if self.names_error(f) => return None,
            AnyFn::Expr(e) => {
                let span = e.span;
                let en = match &e.kind {
                    ExprKind::Name(n) => match self.resolve(n) {
                        Res::Fn(f) => return Some(Shape::of(&self.d.func(f).def.params)),
                        Res::Var(v) => return self.cxr().vars[v.ix()].def.map(|d| Shape::of(&d.params)),
                        Res::Entry(en) if en.var.is_none() => en,
                        _ => return None,
                    },
                    _ => match self.static_entry(e) {
                        Some(en) => en,
                        None => return self.method_params(e),
                    },
                };
                match (en.ty, &en.funcs[..]) {
                    (Some(d), _) => match self.d.find_method(d, "__init__") {
                        Some((_, fs)) => (fs[0], true),
                        None if self.d.ty(d).fields.is_empty() && !self.d.is_method(d, "__is_data") => {
                            // `ValueError("no")` fills a field of a class above.
                            let mut at = Some(d);
                            while let Some(c) = at {
                                if !self.d.ty(c).fields.is_empty() {
                                    return None;
                                }
                                at = self.d.ty(c).base_decl;
                            }
                            return Some(vec![]);
                        }
                        None => return self.data_params(d, span),
                    },
                    (None, [f]) => (*f, false),
                    _ => return None,
                }
            }
        };
        let decl = self.d.func(id);
        if decl.is_std {
            return None;
        }
        let params: &'a [ast::Param] = &decl.def.params;
        Some(Shape::of(if skip && decl.has_self() { &params[1..] } else { params }))
    }

    /// Of `cls.make` or `self.add`
    fn method_params(&mut self, e: &'a Expr) -> Option<Vec<Shape<'a>>> {
        if !matches!(&e.kind, ExprKind::Attr { obj, .. } if matches!(obj.kind, ExprKind::Name(_))) {
            return None;
        }
        let (def, f, object) = self.known_def(e)?;
        let f = self.d.func(f?);
        if f.is_std || object.is_none() && f.has_self() {
            return None;
        }
        Some(Shape::of(&def.params[usize::from(f.has_self())..]))
    }

    /// The body of the closure: calls the function with the values in the list `args` and the dict `names`.
    pub(super) fn any_body(&mut self, f: &AnyFn<'a>, args: TExpr, names: TExpr, span: Span) -> TBlock {
        let before = self.any_body_in.replace(self.cur);
        let body = self.any_call(f, args, names, span);
        self.any_body_in = before;
        body
    }

    fn any_call(&mut self, f: &AnyFn<'a>, args: TExpr, names: TExpr, span: Span) -> TBlock {
        let Some(json) = self.json_type() else { return vec![] };
        let name = self.any_name(f);
        let params = self.any_params(f);
        let mut out = vec![];
        let run = |s: &mut Self, args: Vec<CallArg<'a>>| match f {
            AnyFn::Expr(e) => s.call_args(span, e, args, None),
            AnyFn::Value(v) => {
                let f = s.read_var(*v, span, false);
                s.call_value(f, &name, args, span)
            }
            AnyFn::Local(v) => {
                let f = s.read_var(*v, span, false);
                match s.cxr().vars[v.ix()].def {
                    Some(d) => s.call_local(f, *v, d, args, span),
                    None => s.call_value(f, &name, args, span),
                }
            }
            AnyFn::Method(v, m) => {
                let o = s.read_var(*v, span, false);
                s.method_call(o, m, span, args, None, span)
            }
        };
        let rest = &self.loaded.rest_name;
        let x = match params {
            Some(ps) => {
                let texts = self.t.list(STR);
                let of = |test: &dyn Fn(&Shape) -> bool| {
                    let names = ps.iter().filter(|p| test(p)).map(|p| str_lit(&p.name, span)).collect();
                    TExpr::new(TK::ListLit(names), texts, span)
                };
                let one = |p: &Shape| !p.star && !p.rest;
                let (list, needed, named) = (of(&|p| !p.named && one(p)), of(&|p| !p.optional && one(p)), of(&|p| p.named && one(p)));
                let shown = if self.names_class(f) { format!("{name}.__init__") } else { name.clone() };
                let open = [ps.iter().any(|p| p.star), ps.iter().any(|p| p.rest)].map(|b| boolean(b, span));
                let mut given = vec![str_lit(&shown, span), list, needed, named, args.clone(), names];
                given.extend(open);
                let all = self.json_call("__by_name", given, span);
                let (first, all) = self.temp("names", all);
                out.push(first);
                let mut given = vec![];
                if let Some(star) = ps.iter().find(|p| p.star) {
                    let ty = self.t.list(json);
                    let from = ps.iter().filter(|p| !p.named && one(p)).count();
                    let more = builtin(Builtin::ListSlice, vec![args, int_lit(from as i128, span), int_lit(super::spread::END, span)], ty, span);
                    given.push(CallArg { name: star.ident, value: Av::Rest(more, true) });
                }
                if ps.iter().any(|p| !p.star) {
                    given.push(CallArg { name: Some(rest), value: Av::T(all) });
                }
                run(self, given)
            }
            None if matches!(&*name, "print" | "max" | "min") => {
                let check = self.json_call("__no_names", vec![str_lit(&name, span), names], span);
                out.push(TStmt { kind: TS::Expr(check), span });
                let list = self.t.list(json);
                let x = TExpr::new(TK::Index(args.clone().boxed(), int_lit(0, span).boxed(), true), json, span);
                let one = binary(BinOp::Eq, builtin(Builtin::ListLen, vec![args.clone()], INT, span), int_lit(1, span));
                let all = if &*name == "print" { args } else {
                    // `max([1, 2])`
                    let items = self.method_call_typed(x, "as_list", vec![], span);
                    TExpr::new(TK::Cond(one.boxed(), items.boxed(), args.boxed()), list, span)
                };
                let value = if &*name == "print" { Av::Rest(all, true) } else { Av::T(all) };
                run(self, vec![CallArg { name: None, value }])
            }
            None => {
                let check = self.json_call("__no_names", vec![str_lit(&name, span), names], span);
                out.push(TStmt { kind: TS::Expr(check), span });
                self.by_count(f, args, &name, &run, span)
            }
        };
        let value = match self.t.get(x.ty) {
            TyK::Never | TyK::Error => {
                out.push(TStmt { kind: TS::Expr(x), span });
                return out;
            }
            TyK::Unit => {
                out.push(TStmt { kind: TS::Expr(x), span });
                TExpr::new(TK::None, NONE_T, span)
            }
            _ => x,
        };
        let value = self.coerce(value, json, &Why::Value);
        out.push(TStmt { kind: TS::Return(Some(value)), span });
        out
    }

    /// A function of the library, with one to three arguments: which it takes depends on their number.
    fn by_count(&mut self, f: &AnyFn<'a>, args: TExpr, name: &str, run: &dyn Fn(&mut Self, Vec<CallArg<'a>>) -> TExpr, span: Span) -> TExpr {
        let Some(json) = self.json_type() else { return TExpr::error(span) };
        let (least, most) = match f {
            AnyFn::Expr(e) => {
                let (least, most) = self.arity_of(e);
                (if self.makes_empty(e) { 0 } else { least }, most)
            }
            AnyFn::Method(v, m) => {
                let ty = self.var_ty(*v);
                self.find_method(ty, m, None).map_or((0, 0), |(f, _)| self.d.func(f).arity())
            }
            AnyFn::Value(v) => {
                let ty = self.var_ty(*v);
                let n = if let TyK::Func(ps, _) = self.t.get(ty) { ps.len() } else { 0 };
                (n, n)
            }
            AnyFn::Local(_) => (0, 0),
        };
        let len = builtin(Builtin::ListLen, vec![args.clone()], INT, span);
        let wrong = self.json_call("__wrong_count", vec![str_lit(name, span), len.clone()], span);
        let mut r = wrong;
        let mut failed = None;
        let mut any = false;
        for n in least..=most.min(least + 3) {
            let before = self.moment();
            let one = |i: usize| {
                let x = TExpr::new(TK::Index(args.clone().boxed(), int_lit(i as i128, span).boxed(), true), json, span);
                CallArg { name: None, value: Av::T(x) }
            };
            let outer = std::mem::replace(&mut self.calls_any, matches!(f, AnyFn::Value(_)));
            let x = run(self, (0..n).map(one).collect());
            self.calls_any = outer;
            if self.cxr().diags[before.2..].iter().any(Diag::is_error) {
                failed.get_or_insert_with(|| self.cxr().diags[before.2..].to_vec());
                self.go_back(&before);
                continue;
            }
            any = true;
            let x = if *self.t.kind_ref(x.ty) == TyK::Unit {
                let none = self.coerce(TExpr::new(TK::None, NONE_T, span), json, &Why::Value);
                block(vec![TStmt { kind: TS::Expr(x), span }], none)
            } else {
                self.coerce(x, json, &Why::Value)
            };
            let test = binary(BinOp::Eq, len.clone(), int_lit(n as i128, span));
            r = TExpr::new(TK::Cond(test.boxed(), x.boxed(), r.boxed()), json, span);
        }
        if !any && matches!(f, AnyFn::Value(_)) {
            // `fn(User)` where the program puts no `User` among values of any kind: nothing could be given to it.
            return self.raise_type(&format!("{name}() does not take values of any kind"), span);
        }
        if !any {
            self.cx().diags.extend(failed.unwrap_or_default());
            return TExpr::error(span);
        }
        r
    }

    /// `f: Callable[[], float] = FakeClock()`, where the class has a `__call__`: an object that can be called is a function.
    pub(super) fn is_called_object(&mut self, from: Ty, to: Ty) -> bool {
        let (TyK::Nom(..), TyK::Func(ps, _)) = (self.t.get(from), self.t.get(to)) else { return false };
        let Some((f, _)) = self.find_method(from, "__call__", None) else { return false };
        let (least, most) = self.d.func(f).arity();
        !self.is_json(from) && (least..=most).contains(&ps.len())
    }

    /// `f: Callable = state["on_win"]`: a closure that calls the function in the variable.
    pub(super) fn called_object(&mut self, j: TExpr, to: Ty, span: Span) -> TExpr {
        let (first, j) = self.temp("f", j);
        let TK::Var(v) = j.kind else { return j };
        let f = self.lambda(LamSrc::Method(v, "__call__".into()), Some(to), span);
        block(vec![first], f)
    }
}
