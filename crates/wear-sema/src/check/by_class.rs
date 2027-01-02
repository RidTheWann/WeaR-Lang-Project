//! Calls where the class of the object decides more than which body runs.
//!
//! ```text
//! class Base:                          class Kid(Base):
//!     def hi(self, x=3): ...               def hi(self, x=4): ...      # another default
//!     def run(self): ...                   def run(self, times=2): ... # more parameters
//!     @staticmethod                        @staticmethod
//!     def rule(): ...                      def rule(): ...
//!     @classmethod
//!     def make(cls): return cls()                                      # another `cls`
//! ```
//!
//! `v.hi()` with `v: Base` asks for the class of `v` and then calls the method as that class has it. Methods with
//! the same form in all classes need none of this.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::*;
use wear_syntax::ast::{Expr, ExprKind, UnOp};

/// A class whose objects have another form of the method, and that form.
struct Form {
    class: Ty,
    method: FnId,
    owner: Ty,
}

impl<'a> Checker<'a> {
    /// `o.name(...)` where `f`, the method that the type of `o` has, has other forms in classes below. `Err`: it has none.
    pub(super) fn call_forms(&mut self, o: TExpr, f: FnId, owner: Ty, args: Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> Result<TExpr, (TExpr, Vec<CallArg<'a>>)> {
        let ty = self.t.zonk(o.ty);
        if self.itself_at == Some(span) || !self.is_class(ty) || !self.has_forms(ty, f) {
            return Err((o, args));
        }
        let forms = self.forms(ty, f, &args);
        if forms.is_empty() {
            return Err((o, args));
        }
        let (first, o) = self.hoist(o, "o");
        let mut setup = first;
        let args = self.held_args(args, &mut setup);
        let base = self.call_form(&o, Form { class: ty, method: f, owner }, args.clone(), want, span);
        let mut calls = vec![];
        for form in forms {
            calls.push((form.class, self.call_form(&o, form, args.clone(), want, span)));
        }
        Ok(self.choose_by_class(setup, o, calls, base, span))
    }

    /// The arguments for several calls of which one runs: what they compute is computed once.
    pub(super) fn held_args(&mut self, args: Vec<CallArg<'a>>, setup: &mut TBlock) -> Vec<CallArg<'a>> {
        let mut all = vec![];
        for a in args {
            let value = match a.value {
                Av::E(e) if !matches!(e.kind, ExprKind::Lambda { .. } | ExprKind::None | ExprKind::Int(_) | ExprKind::List(_) | ExprKind::Dict(_) | ExprKind::Name(_)) => {
                    let x = self.value(e, None);
                    Av::T(self.hold(x, setup))
                }
                v => v,
            };
            all.push(CallArg { name: a.name, value });
        }
        all
    }

    /// One of `calls` for an object of its class, where the last that fits counts, else `base`.
    pub(super) fn choose_by_class(&mut self, setup: TBlock, o: TExpr, calls: Vec<(Ty, TExpr)>, base: TExpr, span: Span) -> TExpr {
        let test = |t: Ty| TExpr::new(TK::IsInstance(o.clone().boxed(), t), BOOL, span);
        let calls = calls.into_iter().map(|(t, x)| (test(t), x)).collect();
        self.choose(setup, calls, base, span)
    }

    /// The last of `calls` whose test holds, else `base`.
    pub(super) fn choose(&mut self, mut setup: TBlock, calls: Vec<(TExpr, TExpr)>, base: TExpr, span: Span) -> TExpr {
        let no_value = |s: &Self, x: &TExpr| matches!(s.t.kind_ref(x.ty), TyK::Unit | TyK::Never);
        let run = |x: TExpr| vec![TStmt { kind: TS::Expr(x), span }];
        if no_value(self, &base) && calls.iter().all(|c| no_value(self, &c.1)) {
            let all = calls.into_iter().fold(run(base), |rest, (t, x)| vec![TStmt { kind: TS::If(t, run(x), rest), span }]);
            setup.extend(all);
            return block(setup, TExpr::new(TK::Zero, UNIT, span));
        }
        // A method without `return` gives none.
        let value = |s: &Self, x: TExpr| if *s.t.kind_ref(x.ty) == TyK::Unit { block(run(x), TExpr::new(TK::None, NONE_T, span)) } else { x };
        let base = value(self, base);
        let calls: Vec<(TExpr, TExpr)> = calls.into_iter().map(|(t, x)| (t, value(self, x))).collect();
        let mut ty = base.ty;
        for (_, x) in &calls {
            if matches!(self.t.kind_ref(x.ty), TyK::Never) {
                continue;
            }
            ty = match self.t.get(ty) {
                TyK::Never => x.ty,
                _ => match self.join_parts(ty, x.ty, span) {
                    Some(t) => t,
                    None => {
                        self.mismatch(span, x.ty, ty, &Why::Value);
                        return TExpr::error(span);
                    }
                },
            };
        }
        let fit = |s: &mut Self, x: TExpr| if *s.t.kind_ref(x.ty) == TyK::Never { s.never_as(x, ty) } else { s.coerce(x, ty, &Why::Value) };
        let mut r = fit(self, base);
        for (t, x) in calls {
            let x = fit(self, x);
            r = TExpr::new(TK::Cond(t.boxed(), x.boxed(), r.boxed()), ty, span);
        }
        block(setup, r)
    }

    fn call_form(&mut self, o: &TExpr, form: Form, args: Vec<CallArg<'a>>, want: Option<Ty>, span: Span) -> TExpr {
        let Form { class, method, owner } = form;
        if let Some(text) = self.does_not_fit(method, &args) {
            return self.raise_type(&text, span);
        }
        if self.d.func(method).is_static {
            self.cls = Some(class);
            return self.call_fn(method, Some(owner), None, &[], args, want, span);
        }
        self.defaults_exist(method);
        let same = self.t.zonk(o.ty) == class;
        let o = if same { o.clone() } else { TExpr::new(TK::Downcast(o.clone().boxed()), class, span) };
        self.call_fn(method, Some(owner), Some(o), &[], args, want, span)
    }

    pub(super) fn raise_type(&mut self, text: &str, span: Span) -> TExpr {
        let text = CallArg { name: None, value: Av::T(str_lit(text, span)) };
        let raise = self.d.scopes[0].get("__raise_type").map(|e| e.funcs.clone()).unwrap_or_default();
        let call = self.call_fns(&raise, None, &[], vec![text], None, span);
        TExpr { ty: NEVER, ..call }
    }

    /// What Python says when the method does not take these arguments: `x.area()` where `Square.area(self, scale)`
    /// needs one.
    pub(super) fn does_not_fit(&self, f: FnId, args: &[CallArg<'a>]) -> Option<String> {
        let given = Self::arg_count(args)?;
        let decl = self.d.func(f);
        let ps = decl.params();
        if ps.iter().any(|p| p.star || p.rest) {
            return None;
        }
        let name = match decl.owner {
            FnOwner::Type(t) => format!("{}.{}", self.d.ty(t).name, decl.name()),
            _ => decl.name().to_string(),
        };
        let places = args.iter().filter(|a| a.name.is_none()).count();
        if let Some(n) = args.iter().filter_map(|a| a.name).find(|n| !ps.iter().any(|p| p.name.name == n.name)) {
            return Some(format!("{name}() got an unexpected keyword argument '{}'", n.name));
        }
        let own = usize::from(!decl.is_static || decl.def.cls.is_some());
        let most = ps.iter().filter(|p| !p.named).count();
        if places > most {
            let s = if most + own == 1 { "" } else { "s" };
            return Some(format!("{name}() takes {} positional argument{s} but {} were given", most + own, places + own));
        }
        let missing: Vec<&str> = omitted(ps, args).filter(|p| p.default.is_none()).map(|p| &*p.name.name).collect();
        if missing.is_empty() || given >= ps.len() {
            return None;
        }
        let names: Vec<String> = missing.iter().map(|n| format!("'{n}'")).collect();
        let s = if names.len() == 1 { "" } else { "s" };
        let list = match &names[..] {
            [a] => a.clone(),
            [a, b] => format!("{a} and {b}"),
            [all @ .., last] => format!("{}, and {last}", all.join(", ")),
            [] => return None,
        };
        Some(format!("{name}() missing {} required positional argument{s}: {list}", names.len()))
    }

    /// A class below `ty` has another form of `f`, for some arguments.
    fn has_forms(&mut self, ty: Ty, f: FnId) -> bool {
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return false };
        if self.d.ty(d).children.is_empty() {
            return false;
        }
        if let Some(known) = self.forms_known.get(&(d, f)) {
            return *known;
        }
        let key = self.d.func(f).key();
        let (mut found, mut todo) = (self.asks_class(f), self.d.real_children(d));
        while let (false, Some(c)) = (found, todo.pop()) {
            todo.extend(self.d.real_children(c));
            let fs = self.d.find_method(c, &key).map(|m| m.1).unwrap_or_default();
            found = fs.iter().any(|g| *g != f && !self.same_form(f, *g, &[]));
        }
        self.forms_known.insert((d, f), found);
        found
    }

    /// A class method that does something with `cls` is another one for every class.
    fn asks_class(&self, f: FnId) -> bool {
        let def = self.d.func(f).def;
        def.cls.as_ref().is_some_and(|c| def.body.iter().any(|s| scan::mentions_name(s, &c.name)))
    }

    /// The forms in the classes below `ty` for a call with these arguments, a class before those below it.
    fn forms(&mut self, ty: Ty, f: FnId, args: &[CallArg<'a>]) -> Vec<Form> {
        let key = self.d.func(f).key();
        let mut out: Vec<Form> = vec![];
        for class in self.classes_below(ty) {
            if !self.may_have_objects(class) {
                continue;
            }
            let Some((g, owner)) = self.method_for(class, &key, args) else { continue };
            // What an object of this class gets without an own entry.
            let mut above = f;
            for o in &out {
                if self.is_subtype(class, o.class) {
                    above = o.method;
                }
            }
            if g == above && !self.asks_class(g) || g != above && !self.d.func(g).is_static && self.same_form(above, g, args) {
                continue;
            }
            out.push(Form { class, method: g, owner });
        }
        out
    }

    /// The program makes objects of this class, as far as it is known. If one turns up later, everything starts again.
    pub(super) fn may_have_objects(&mut self, class: Ty) -> bool {
        let &TyK::Nom(d, _) = self.t.kind_ref(class) else { return false };
        if self.made_before.contains(&d) || !self.unused_class(class) {
            return true;
        }
        self.left_out.insert(d);
        false
    }

    /// Calls with these arguments may go through the table of virtual methods: the parameters that they
    /// leave out have the same default values.
    fn same_form(&self, f: FnId, g: FnId, args: &[CallArg<'a>]) -> bool {
        let (a, b) = (self.d.func(f), self.d.func(g));
        if a.is_static || b.is_static || a.marks.getter || b.marks.getter {
            return a.is_static == b.is_static && !a.is_static;
        }
        let (ps, qs) = (a.params(), b.params());
        if ps.len() != qs.len() {
            return false;
        }
        let module = a.module == b.module;
        let same = |p: &ast::Param, q: &ast::Param| match (&p.default, &q.default) {
            (None, None) => true,
            (Some(x), Some(y)) => same_value(x, y, module),
            _ => false,
        };
        // The first parameter that the arguments name belongs to another place.
        let named = args.iter().filter_map(|a| a.name);
        let moved = |n: &ast::Ident| ps.iter().position(|p| p.name.name == n.name) != qs.iter().position(|p| p.name.name == n.name);
        if named.into_iter().any(moved) {
            return false;
        }
        let (left, right): (Vec<_>, Vec<_>) = (omitted(ps, args).collect(), omitted(qs, args).collect());
        left.len() == right.len() && left.into_iter().zip(right).all(|(p, q)| same(p, q))
    }
}

/// Parameters, without `self`, that get no argument. With `*xs` among the arguments that may be any of them.
fn omitted<'p>(ps: &'p [ast::Param], args: &[CallArg]) -> impl Iterator<Item = &'p ast::Param> {
    let places = match Checker::arg_count(args) {
        Some(_) => args.iter().filter(|a| a.name.is_none()).count(),
        None => 0,
    };
    let names: Vec<Name> = args.iter().filter_map(|a| a.name).map(|n| n.name.clone()).collect();
    ps.iter().enumerate().filter(move |(i, p)| (*i >= places || p.named) && !names.contains(&p.name.name)).map(|(_, p)| p)
}

/// Two default values are the same wherever they stand. `module`: they are in the same file.
fn same_value(a: &Expr, b: &Expr, module: bool) -> bool {
    let all = |xs: &[Expr], ys: &[Expr]| xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| same_value(x, y, module));
    match (&a.kind, &b.kind) {
        (ExprKind::None, ExprKind::None) => true,
        (ExprKind::Int(a), ExprKind::Int(b)) => a == b,
        (ExprKind::Float(a), ExprKind::Float(b)) => a == b,
        (ExprKind::Bool(a), ExprKind::Bool(b)) => a == b,
        (ExprKind::Str(a), ExprKind::Str(b)) => a == b,
        (ExprKind::Name(a), ExprKind::Name(b)) => a == b && module,
        (ExprKind::Attr { obj: x, name: a, .. }, ExprKind::Attr { obj: y, name: b, .. }) => a.name == b.name && same_value(x, y, module),
        (ExprKind::Unary(UnOp::Neg, a), ExprKind::Unary(UnOp::Neg, b)) => same_value(a, b, module),
        (ExprKind::Tuple(a), ExprKind::Tuple(b)) => all(a, b),
        // Made anew in every call.
        (ExprKind::List(a), ExprKind::List(b)) => a.is_empty() && b.is_empty(),
        (ExprKind::Dict(a), ExprKind::Dict(b)) => a.is_empty() && b.is_empty(),
        _ => false,
    }
}
