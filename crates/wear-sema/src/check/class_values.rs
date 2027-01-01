//! Attributes of classes that the program keeps as values: `c.unit` and `c.make()` in `for c in (Meter, Foot): ...`.
//!
//! Such a value is a function that makes objects, a `Json` or a `fn(...) -> Meter`, and it knows its name. So `c.unit`
//! asks for that name and reads the variable of the class that is called so.

use super::calls::{Av, CallArg};
use super::class_vars::Source;
use super::exprs::*;
use super::*;
use wear_ir::Builtin;
use wear_syntax::ast::{Expr, ExprKind, Ident};

impl<'a> Checker<'a> {
    /// `e` becomes a value of any kind. It may be the name of a class.
    pub(super) fn note_class_value(&mut self, e: &'a Expr) {
        if let Some(d) = self.static_entry(e).and_then(|en| en.ty) {
            self.add_class_value(d);
        }
    }

    /// The function value `f` becomes a value of any kind. It may be a class, too.
    pub(super) fn note_class_type(&mut self, f: &TExpr) {
        let all = self.classes_in(f);
        all.into_iter().for_each(|d| self.add_class_value(d));
    }

    fn add_class_value(&mut self, d: DeclId) {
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

    /// Classes get among values of any kind.
    pub(super) fn any_class_values(&mut self) -> bool {
        self.asked_class_values = true;
        !self.class_values.is_empty()
    }

    /// `x = cls(*a)` with a class in `cls`: `x` is an object of it.
    pub(super) fn is_made(&mut self, x: &'a Expr) -> bool {
        fn calls<'b>(b: &'b ast::Block, x: &Name, out: &mut Vec<Option<&'b Name>>) {
            for s in b {
                let (targets, value): (&[Expr], _) = match &s.kind {
                    ast::StmtKind::Assign { targets, value } => (targets, Some(value)),
                    ast::StmtKind::Decl { target, value, .. } => (std::slice::from_ref(target), value.as_ref()),
                    ast::StmtKind::For { target, .. } | ast::StmtKind::AugAssign { target, .. } => (std::slice::from_ref(target), None),
                    ast::StmtKind::Func(f) => {
                        calls(&f.body, x, out);
                        continue;
                    }
                    _ => (&[], None),
                };
                let mut names = vec![];
                targets.iter().for_each(|t| scan::target_names(t, &mut names));
                if names.iter().any(|n| n.0 == *x) {
                    out.push(match value.map(|v| &v.kind) {
                        Some(ExprKind::Call { callee, .. }) => if let ExprKind::Name(f) = &callee.kind { Some(f) } else { None },
                        _ => None,
                    });
                }
                scan::child_blocks(s).into_iter().for_each(|b| calls(b, x, out));
            }
        }
        let ExprKind::Name(n) = &x.kind else { return false };
        let InstKind::Fn(f) = self.insts[self.cxr().inst.ix()].kind else { return false };
        let mut found = vec![];
        calls(&self.d.func(f).def.body, n, &mut found);
        !found.is_empty() && found.into_iter().all(|f| f.is_some_and(|f| matches!(self.resolve(f), Res::Var(_))))
    }

    /// The attribute `name` for the classes of the program whose objects get among values of any kind.
    pub(super) fn make_held_field(&mut self, name: &Ident) -> bool {
        let mut made = false;
        for t in self.held() {
            made |= self.make_field(t, name);
        }
        made
    }

    /// A value of any kind can be the class `d`.
    pub(super) fn any_class_value(&mut self, d: DeclId) -> bool {
        self.asked_class_values = true;
        self.class_values.contains(&d)
    }

    /// `c` is the class `d`.
    pub(super) fn is_class_value(&mut self, c: &TExpr, d: DeclId, span: Span) -> TExpr {
        let name = str_lit(crate::inner_classes::last(&self.d.ty(d).name), span);
        if self.is_json(c.ty) {
            return self.method_call_typed(c.clone(), "__is_fn", vec![name], span);
        }
        let own = self.prelude_call("__fn_short_name", vec![c.clone()], span);
        builtin(Builtin::StrEq, vec![own, name], BOOL, span)
    }

    /// Raises the error of an attribute that the value does not have.
    fn lacks(&mut self, c: &TExpr, name: &str, span: Span) -> TExpr {
        let fits = self.classes_in(c).into_iter().map(|d| self.is_class_value(c, d, span)).collect::<Vec<_>>().into_iter().reduce(or);
        let class = match self.is_json(c.ty) {
            true => self.method_call_typed(c.clone(), "__class_name", vec![], span),
            false => self.prelude_call("__fn_short_name", vec![c.clone()], span),
        };
        let kind = match self.is_json(c.ty) {
            true => self.name_of_type(c.clone(), span),
            false => str_lit("function", span),
        };
        let test = fits.unwrap_or(boolean(false, span));
        let call = self.prelude_call("__raise_lacks", vec![test, class, kind, str_lit(name, span)], span);
        TExpr { ty: NEVER, ..call }
    }

    /// `hasattr(c, "unit")` for a value of any kind or a class. None: nothing of that kind can have it.
    pub(super) fn value_has(&mut self, c: &TExpr, name: &str, span: Span) -> Option<TExpr> {
        let mut tests = vec![];
        for d in self.classes_in(c) {
            if self.source(d, name).is_some() || self.d.find_method(d, name).is_some() {
                tests.push(self.is_class_value(c, d, span));
            }
        }
        if self.is_json(c.ty) {
            tests.extend(self.things_with(c, name));
        }
        tests.into_iter().reduce(or)
    }

    /// `c.unit`. None: no class that `c` can be has such a variable.
    pub(super) fn class_value_attr(&mut self, c: &TExpr, name: &Ident, span: Span, want: Option<Ty>) -> Option<TExpr> {
        let all = self.classes_in(c);
        let found: Vec<(DeclId, Source)> = all.iter().filter_map(|d| Some((*d, self.source(*d, &name.name)?))).collect();
        if found.is_empty() {
            return None;
        }
        let (setup, c) = self.hoist(c.clone(), "c");
        let mut reads = vec![];
        let without = all.iter().filter(|d| !found.iter().any(|f| f.0 == **d)).map(|d| self.is_class_value(&c, *d, span)).collect::<Vec<_>>();
        if let Some(test) = without.into_iter().reduce(or) {
            reads.push((test, self.lacks(&c, &name.name, span)));
        }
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

    /// `c.title = value` with a class in `c`: the program is read once more, and then the class does it, see `class_vars.rs`.
    pub(super) fn sets_class_value(&mut self, c: &TExpr, name: &Ident, span: Span) -> bool {
        if self.strict || self.cxr().env.is_std {
            return false;
        }
        let all = self.classes_in(c);
        let (have, rest): (Vec<DeclId>, Vec<DeclId>) = all.into_iter().partition(|d| self.source(*d, &name.name).is_some());
        if have.is_empty() && rest.is_empty() {
            return false;
        }
        let first = |d: &DeclId| !rest.iter().any(|b| b != d && self.d.is_a(*d, *b));
        let new = rest.iter().filter(|d| first(d)).map(|d| self.d.ty(*d).name.clone());
        let found = std::iter::once(name.name.clone()).chain(new).collect();
        self.class_sets.insert(span, found);
        true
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
