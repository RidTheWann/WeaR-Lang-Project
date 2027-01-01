//! Attributes of classes that the program keeps as values: `c.unit` and `c.make()` in `for c in (Meter, Foot): ...`.
//!
//! Such a value is a function that makes objects, a `Json` or a `fn(...) -> Meter`, and it knows its name. So `c.unit`
//! asks for that name and reads the variable of the class that is called so.

use super::calls::{Av, CallArg};
use super::class_vars::Source;
use super::exprs::*;
use super::*;
use wear_ir::Builtin;
use wear_syntax::ast::{Expr, Ident};

impl<'a> Checker<'a> {
    /// `e` becomes a value of any kind. It may be the name of a class.
    pub(super) fn note_class_value(&mut self, e: &'a Expr) {
        let Some(d) = self.static_entry(e).and_then(|en| en.ty) else { return };
        let is_own = matches!(self.d.ty(d).kind, TypeKind::Class | TypeKind::Struct) && !self.is_std_mod(self.d.ty(d).module);
        if is_own && self.d.ty(d).generics.is_empty() && self.class_values.insert(d) {
            self.start_again |= self.asked_class_values;
        }
    }

    /// The classes that the value can stand for.
    fn classes_in(&mut self, c: &TExpr) -> Vec<DeclId> {
        let ty = self.concrete(c.ty);
        if self.is_json(ty) {
            self.asked_class_values = true;
            let mut all: Vec<DeclId> = self.class_values.iter().copied().collect();
            all.sort();
            return all;
        }
        let TyK::Func(_, made) = self.t.get(ty) else { return vec![] };
        let made = self.concrete(made);
        if !self.is_class(made) {
            return vec![];
        }
        let below = self.classes_below(made);
        let class = |t: Ty| if let TyK::Nom(d, args) = self.t.get(t) { Some(d).filter(|_| args.is_empty()) } else { None };
        std::iter::once(made).chain(below).filter_map(class).collect()
    }

    /// `c` is the class `d`.
    fn is_class_value(&mut self, c: &TExpr, d: DeclId, span: Span) -> TExpr {
        let name = str_lit(crate::inner_classes::last(&self.d.ty(d).name), span);
        if self.is_json(c.ty) {
            return self.method_call_typed(c.clone(), "__is_fn", vec![name], span);
        }
        let own = self.prelude_call("__fn_short_name", vec![c.clone()], span);
        builtin(Builtin::StrEq, vec![own, name], BOOL, span)
    }

    /// Raises the error of an attribute that the value does not have.
    fn lacks(&mut self, c: &TExpr, name: &str, span: Span) -> TExpr {
        let kind = self.name_of_type(c.clone(), span);
        let call = self.prelude_call("__raise_lacks", vec![kind, str_lit(name, span)], span);
        TExpr { ty: NEVER, ..call }
    }

    /// `c.unit`. None: no class that `c` can be has such a variable.
    pub(super) fn class_value_attr(&mut self, c: &TExpr, name: &Ident, span: Span, want: Option<Ty>) -> Option<TExpr> {
        let all = self.classes_in(c);
        let found: Vec<(DeclId, Source)> = all.into_iter().filter_map(|d| Some((d, self.source(d, &name.name)?))).collect();
        if found.is_empty() {
            return None;
        }
        let (setup, c) = self.hoist(c.clone(), "c");
        let mut reads = vec![];
        for (d, from) in found {
            let ty = self.t.mk(TyK::Nom(d, Rc::from([])));
            let value = self.source_value(ty, from, span)?;
            reads.push((self.is_class_value(&c, d, span), value));
        }
        let other = if self.is_json(c.ty) { self.object_field(&c, name, span, want) } else { None };
        let other = match other {
            Some(x) => self.rvalue(x),
            None => self.lacks(&c, &name.name, span),
        };
        Some(self.choose(setup, reads, other, span))
    }

    /// `c.make(...)` with a class method or a static method. None: no class that `c` can be has one.
    pub(super) fn class_value_call(&mut self, c: &TExpr, name: &str, at: Span, args: &mut Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> Option<TExpr> {
        let mut found = vec![];
        for d in self.classes_in(c) {
            let ty = self.t.mk(TyK::Nom(d, Rc::from([])));
            if let Some((f, owner)) = self.method_for(ty, name, args).filter(|f| self.d.func(f.0).is_static) {
                found.push((d, ty, f, owner));
            }
        }
        if found.is_empty() {
            return None;
        }
        let (mut setup, c) = self.hoist(c.clone(), "c");
        let args = self.held_args(std::mem::take(args), &mut setup);
        let mut calls = vec![];
        for (d, ty, f, owner) in found {
            self.cls = Some(ty);
            let call = self.call_fn(f, Some(owner), None, &[], args.clone(), want, span);
            calls.push((self.is_class_value(&c, d, span), call));
        }
        let other = if self.is_json(c.ty) { self.object_method(&c, name, at, &mut args.clone(), want, span) } else { None };
        let other = match other {
            Some(x) => x,
            None if self.is_json(c.ty) && self.find_method(c.ty, name, None).is_some() => {
                let args = args.into_iter().map(|a| CallArg { name: a.name, value: match a.value { Av::E(e) => Av::E(e), v => v } }).collect();
                let before = std::mem::replace(&mut self.plain_json, true);
                let x = self.method_call(c, name, at, args, want, span);
                self.plain_json = before;
                x
            }
            None => self.lacks(&c, name, span),
        };
        Some(self.choose(setup, calls, other, span))
    }
}
