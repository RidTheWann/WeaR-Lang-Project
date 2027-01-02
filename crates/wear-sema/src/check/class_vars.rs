//! Variables of classes: `Dog.count`, `cls.count`, `self.count` and `type(x).count`.
//!
//! `x.rate` with `x: Account` is the variable of the class of the object: `class Gold(Account): rate = 0.2` has its
//! own. A class that has none reads the one above. If the program assigns it through such a class, the class has a
//! variable that follows the one above until then, see `class_vars.rs` of the analyser.

use super::calls::{is_pure, CallArg};
use super::exprs::*;
use super::stmts::Dest;
use super::*;
use crate::class_vars::SET;
use wear_syntax::ast::{Expr, Ident};

/// Where a class has an attribute from.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Source {
    Variable(GlobId),
    /// The value that new objects get: of the class that says so, for the field with this number.
    Default(DeclId, u32),
}

impl<'a> Checker<'a> {
    fn own_variable(&self, d: DeclId, name: &str) -> Option<GlobId> {
        self.d.ty(d).consts.iter().find(|c| &*c.0 == name).map(|c| c.1)
    }

    /// The variable `name` that the class `d` has itself or from a class above, and the class it is from.
    pub(super) fn class_variable(&self, d: DeclId, name: &str) -> Option<(DeclId, GlobId)> {
        std::iter::successors(Some(d), |c| self.d.ty(*c).base_decl).find_map(|c| Some((c, self.own_variable(c, name)?)))
    }

    /// `o.name` where the class of `o`, or one below it, has such a variable.
    pub(super) fn variable_of(&mut self, o: &TExpr, name: &Ident, span: Span) -> Option<TExpr> {
        let ty = self.t.zonk(o.ty);
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return None };
        let base = self.class_variable(d, &name.name).map(|v| v.1);
        if !self.is_class(ty) || self.d.ty(d).children.is_empty() || self.field(ty, &name.name).is_some() {
            return base.map(|g| self.variable_read(o, g, span));
        }
        let others = self.other_sources(ty, base.map(Source::Variable), |s, k| s.class_variable(k, &name.name).map(|v| Source::Variable(v.1)));
        if others.is_empty() {
            return base.map(|g| self.variable_read(o, g, span));
        }
        let (setup, o) = self.hoist(o.clone(), "o");
        let calls = others.into_iter().filter_map(|(t, s)| Some((t, self.source_value(t, s?, span)?))).collect();
        let base = match base {
            Some(g) => self.read_global(g, span, false),
            None => self.no_attribute(&o, name, span),
        };
        Some(self.choose_by_class(setup, o, calls, base, span))
    }

    fn variable_read(&mut self, o: &TExpr, g: GlobId, span: Span) -> TExpr {
        let x = self.read_global(g, span, false);
        if is_pure(o) {
            return x;
        }
        // `Dog().legs` creates the dog all the same.
        let ty = x.ty;
        TExpr::new(TK::Block(vec![TStmt { kind: TS::Expr(o.clone()), span }], x.boxed()), ty, span)
    }

    /// Classes below `ty` that have the attribute from another place than the class above them, a class before those below it.
    fn other_sources(&mut self, ty: Ty, base: Option<Source>, find: impl Fn(&mut Self, DeclId) -> Option<Source>) -> Vec<(Ty, Option<Source>)> {
        let mut out: Vec<(Ty, Option<Source>)> = vec![];
        for class in self.classes_below(ty) {
            let &TyK::Nom(d, _) = self.t.kind_ref(class) else { continue };
            let own = find(self, d);
            let mut above = base;
            for (t, s) in &out {
                if self.is_subtype(class, *t) {
                    above = *s;
                }
            }
            if own != above && self.may_have_objects(class) {
                out.push((class, own));
            }
        }
        out
    }

    pub(super) fn source_value(&mut self, class: Ty, s: Source, span: Span) -> Option<TExpr> {
        match s {
            Source::Variable(g) => Some(self.read_global(g, span, false)),
            Source::Default(_, i) => {
                let v = self.value_for_all(class, i)?;
                Some(TExpr { span, ..v })
            }
        }
    }

    /// The value that every new object gets for a field, if all of them get the same one: `legs = 4`, and `items = []`
    /// where the class keeps the list.
    pub(super) fn value_for_all(&mut self, class: Ty, field: u32) -> Option<TExpr> {
        let is_kept = |e: &Expr| matches!(&e.kind, ast::ExprKind::Attr { name, .. } if name.name.ends_with(crate::class_bodies::ONCE));
        // A text stays the same in a field for any kind of value, too.
        let is_plain = |e: &Expr| matches!(e.kind, ast::ExprKind::Int(_) | ast::ExprKind::Float(_) | ast::ExprKind::Str(_) | ast::ExprKind::Bool(_) | ast::ExprKind::None);
        let kept = self.default_expr(class, field).is_some_and(|(e, _)| is_kept(e) || is_plain(e));
        self.field_default(class, field).filter(|v| kept || v.is_literal() || self.never_changes(v.ty))
    }

    /// Raises the error of an attribute that the object does not have.
    fn no_attribute(&mut self, o: &TExpr, name: &Ident, span: Span) -> TExpr {
        let text = format!("'{}' object has no attribute '{}'", self.python_name(o.ty), name.name);
        let text = CallArg { name: None, value: super::calls::Av::T(str_lit(&text, span)) };
        let fs = self.d.scopes[0].get("__raise_attribute").map(|e| e.funcs.clone()).unwrap_or_default();
        let call = self.call_fns(&fs, None, &[], vec![text], None, span);
        TExpr { ty: NEVER, ..call }
    }

    /// `type(x).legs`: what the class of `x` says about its objects. None if it is something else.
    pub(super) fn attr_of_type(&mut self, x: &'a Expr, name: &'a Ident, span: Span) -> Option<TExpr> {
        let before = self.moment();
        let o = self.value(x, None);
        let ty = self.concrete(o.ty);
        let found = self.attr_of_class(o, ty, name, span);
        if found.is_none() {
            self.go_back(&before);
        }
        found
    }

    fn attr_of_class(&mut self, o: TExpr, ty: Ty, name: &'a Ident, span: Span) -> Option<TExpr> {
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return None };
        if self.d.ty(d).kind == TypeKind::Enum || self.is_json(ty) {
            return None;
        }
        let of = |s: &mut Self, k: DeclId| s.source(k, &name.name);
        let base = of(self, d);
        let others = if self.is_class(ty) { self.other_sources(ty, base, of) } else { vec![] };
        if base.is_none() && others.is_empty() {
            return None;
        }
        let (setup, o) = self.hoist(o, "o");
        let mut calls = vec![];
        for (t, s) in others {
            let value = match s {
                Some(s) => self.source_value(t, s, span)?,
                None => self.no_attribute(&TExpr { ty: t, ..o.clone() }, name, span),
            };
            calls.push((t, value));
        }
        let base = match base {
            Some(s) => self.source_value(ty, s, span)?,
            None => self.no_attribute(&o, name, span),
        };
        Some(self.choose_by_class(setup, o, calls, base, span))
    }

    /// What `D.name` is, if that is a variable of the class or the default of a field.
    pub(super) fn source(&mut self, d: DeclId, name: &str) -> Option<Source> {
        if let Some((_, g)) = self.class_variable(d, name) {
            return Some(Source::Variable(g));
        }
        let says = |c: &DeclId, name: &str| {
            let t = self.d.ty(*c);
            t.fields.iter().chain(&t.defaults).any(|f| &*f.name == name && f.default.is_some())
        };
        // A property that stands for a field, see `attr_props.rs`.
        let kept = format!("{name}{}", crate::attr_props::OWN);
        let name = match self.d.find_method(d, name) {
            Some((c, _)) if says(&c, &kept) => &kept,
            Some(_) => return None,
            None => name,
        };
        let at = std::iter::successors(Some(d), |c| self.d.ty(*c).base_decl).find(|c| says(c, name))?;
        if !self.d.ty(d).generics.is_empty() {
            return None;
        }
        let ty = self.t.mk(TyK::Nom(d, Rc::from([])));
        let (i, _) = self.field(ty, name)?;
        Some(Source::Default(at, i))
    }

    /// `C.name = value` changes the variable `g` of the class `c`. What belongs to it, for the statement around: before it,
    /// that the class has one of its own now, and behind it, the variables below that follow this one.
    pub(super) fn note_variable_store(&mut self, c: DeclId, g: GlobId, name: &str, span: Span) {
        let flag = format!("{name}{SET}");
        if let Some(set) = self.own_variable(c, &flag) {
            let place = TExpr::new(TK::Global(set), BOOL, span);
            self.cx().stmt_first.push(TStmt { kind: TS::Assign(place, boolean(true, span)), span });
        }
        let mut todo: Vec<(DeclId, GlobId)> = self.d.ty(c).children.iter().map(|k| (*k, g)).collect();
        while let Some((k, above)) = todo.pop() {
            let mut from = above;
            if let Some(own) = self.own_variable(k, name) {
                let Some(set) = self.own_variable(k, &flag) else { continue };
                from = own;
                let place = TExpr::new(TK::Global(own), self.globals[own.ix()].ty, span);
                let value = TExpr::new(TK::Global(above), self.globals[above.ix()].ty, span);
                let copy = self.store(Dest::Place { place, name: name.to_string(), init: None }, value, span);
                let test = not(TExpr::new(TK::Global(set), BOOL, span));
                self.cx().stmt_last.push(TStmt { kind: TS::If(test, copy, vec![]), span });
            }
            todo.extend(self.d.ty(k).children.iter().map(|k| (*k, from)));
        }
    }

    /// `type(x)(...)`: a new object of the class that `x` has. None: that is no class of the program.
    pub(super) fn make_alike(&mut self, x: &'a Expr, args: Vec<CallArg<'a>>, span: Span) -> Result<TExpr, Vec<CallArg<'a>>> {
        let before = self.moment();
        let o = self.value(x, None);
        let ty = self.concrete(o.ty);
        let is_own = matches!(self.t.kind_ref(ty), &TyK::Nom(d, _) if matches!(self.d.ty(d).kind, TypeKind::Class | TypeKind::Struct));
        if !is_own || self.is_json(ty) {
            self.go_back(&before);
            return Err(args);
        }
        if !self.is_class(ty) {
            let first = if o.is_simple() { vec![] } else { vec![TStmt { kind: TS::Expr(o), span }] };
            let new = self.construct_from(ty, args, span);
            return Ok(block(first, new));
        }
        let (mut setup, o) = self.hoist(o, "o");
        let below: Vec<Ty> = self.classes_below(ty).into_iter().filter(|t| self.may_have_objects(*t)).collect();
        let args = if below.is_empty() { args } else { self.held_args(args, &mut setup) };
        let mut news = vec![];
        for t in below {
            let new = self.new_of_kind(t, args.clone(), span);
            news.push((t, self.upcast_to(new, ty)));
        }
        let abstract_ = matches!(self.t.kind_ref(ty), &TyK::Nom(d, _) if self.missing_method(d).is_some());
        if abstract_ || !news.is_empty() && self.unused_class(ty) {
            if let Some((_, last)) = news.pop() {
                news.reverse();
                let rest = news.into_iter().rev().collect();
                return Ok(self.choose_by_class(setup, o, rest, last, span));
            }
        }
        let base = self.new_of_kind(ty, args, span);
        Ok(self.choose_by_class(setup, o, news, base, span))
    }

    fn new_of_kind(&mut self, ty: Ty, args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let text = self.method_for(ty, "__init__", &args).and_then(|(f, _)| self.does_not_fit(f, &args));
        match text {
            Some(text) => self.raise_type(&text, span),
            None => self.construct_from(ty, args, span),
        }
    }

    /// `type(x).make(...)` and `type(x).area(x)`
    pub(super) fn call_of_type(&mut self, x: &'a Expr, name: &'a Ident, mut args: Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> Result<TExpr, Vec<CallArg<'a>>> {
        let before = self.moment();
        let o = self.value(x, None);
        let ty = self.concrete(o.ty);
        let found = if self.is_json(ty) { None } else { self.method_for(ty, &name.name, &args) };
        let Some((f, _)) = found.filter(|f| !self.d.func(f.0).marks.getter) else {
            self.go_back(&before);
            return Err(args);
        };
        if !self.d.func(f).is_static {
            // The object is the first argument.
            let same = |a: &CallArg| matches!((&a.value, &x.kind), (super::calls::Av::E(ast::Expr { kind: ast::ExprKind::Name(a), .. }), ast::ExprKind::Name(b)) if a == b);
            if !args.first().is_some_and(|a| a.name.is_none() && same(a)) {
                self.go_back(&before);
                return Err(args);
            }
            args.remove(0);
        }
        Ok(self.method_call(o, &name.name, name.span, args, want, span))
    }
}
