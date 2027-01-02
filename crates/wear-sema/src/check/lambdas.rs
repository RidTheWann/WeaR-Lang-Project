//! Closures: lambdas, local functions that use variables of the enclosing function, and function,
//! type or method names used as values.
//!
//! A closure whose parameter types are not known yet waits (`LamState::Pending`) together with the
//! scope it was written in, and is checked as soon as some other code has fixed them.

use super::calls::{Av, CallArg};
use super::infer::Why;
use super::things::AnyFn;
use super::*;
use crate::decls::FnOwner;
use wear_syntax::ast::LambdaBody;
use wear_syntax::name::numbered;

/// Parameters without a default value.
fn least_count(params: &[ast::Param]) -> usize {
    params.iter().rposition(|p| p.default.is_none()).map_or(0, |i| i + 1)
}

/// Name of a declared function that no other one has.
pub fn origin_of(f: FnId) -> String {
    numbered("def ", f.0 as usize)
}

/// Nobody wrote the call of a function that is given away by its name: an error about its arguments must say what they are.
fn tell_count(d: &mut Diag, given: usize) {
    let Some(help) = d.help.as_mut().filter(|h| h.en.starts_with("the signature is")) else { return };
    let (en, id) = match given {
        0 => ("without arguments".to_string(), "tanpa argumen".to_string()),
        1 => ("with 1 argument".to_string(), "dengan 1 argumen".to_string()),
        n => (format!("with {n} arguments"), format!("dengan {n} argumen")),
    };
    help.en = format!("it is called {en} here; {}", help.en);
    help.id = format!("di sini ia dipanggil {id}; {}", help.id);
}

impl<'a> Checker<'a> {
    /// Creates a closure. `want` is the expected type, if there is one.
    pub fn lambda(&mut self, src: LamSrc<'a>, want: Option<Ty>, span: Span) -> TExpr {
        self.lambda_of(src, want, vec![], span)
    }

    /// `declared`: parameter types that are known from elsewhere.
    pub fn lambda_of(&mut self, src: LamSrc<'a>, want: Option<Ty>, declared: Vec<Option<Ty>>, span: Span) -> TExpr {
        if let LamSrc::Lambda { params, .. } = &src {
            if let Some(p) = params.iter().find(|p| p.star || p.rest || p.named) {
                self.diag(
                    Diag::error(p.name.span, "a lambda behind `for` cannot have such a parameter", "lambda di belakang `for` tidak bisa punya parameter seperti ini")
                        .help("write a `def`", "tulis sebuah `fungsi`"),
                );
                return TExpr::error(span);
            }
        }
        let any = want.is_some_and(|w| self.is_json(w) || matches!(self.t.kind_ref(w), &TyK::Optional(t) if self.is_json(t)));
        if any && !self.strict && !matches!(src, LamSrc::Gen { .. }) {
            if let Some(x) = self.any_function(src.clone(), span) {
                return x;
            }
        }
        let hint = want.and_then(|w| self.expected(w, |k| if let TyK::Func(ps, r) = k { Some((ps.to_vec(), r)) } else { None }));
        let (mut arity, mut or_none) = (None, false);
        let count = match (&src, &hint) {
            (LamSrc::Lambda { params, .. }, Some((ps, _))) => ps.len().clamp(least_count(params), params.len()),
            (LamSrc::Def(d), _) => d.params.len(),
            (_, Some((ps, _))) => ps.len(),
            _ => match self.known_arity(span) {
                Some(n) => n,
                None => {
                    let (least, most) = match &src {
                        LamSrc::Lambda { params, .. } => (least_count(params), params.len()),
                        LamSrc::Method(v, name) => {
                            let ty = self.var_ty(*v);
                            self.find_method(ty, name, None).map_or((0, 0), |(f, _)| self.d.func(f).arity())
                        }
                        LamSrc::Name(e) => self.arity_of(e),
                        _ => (0, 0),
                    };
                    arity = (most > least).then_some((least, most));
                    or_none = least == 1 && matches!(&src, LamSrc::Name(e) if self.makes_empty(e));
                    least
                }
            },
        };
        let hint = hint.filter(|h| h.0.len() == count);
        let declared = if hint.is_none() && declared.is_empty() { self.declared_params(&src, count) } else { declared };
        let mut params = vec![];
        for i in 0..count {
            let te = match &src {
                LamSrc::Lambda { params, .. } => params[i].ty.as_ref(),
                LamSrc::Def(d) => d.params[i].ty.as_ref(),
                _ => None,
            };
            params.push(match (te, &hint) {
                (Some(te), _) => self.lower_type(te),
                (None, Some((ps, _))) => ps[i],
                (None, None) => match declared.get(i).copied().flatten() {
                    Some(t) => t,
                    None => self.open(span, i as u32),
                },
            });
        }
        let ret = match (&src, &hint) {
            (LamSrc::Def(_), Some((_, r))) => *r,
            (LamSrc::Def(d), None) if d.body.yields() => {
                let env = &self.cxr().env;
                let (module, generics) = (env.module, env.generics.clone());
                self.generator_ret(d, module, &generics, (self.trace(), span, u32::MAX))
            }
            (LamSrc::Lambda { body: LambdaBody::Block(b), .. }, _) if scan::yields(b) => {
                let it = self.open_iter(b, (self.trace(), span, u32::MAX));
                if let Some((_, r)) = &hint {
                    self.t.unify(*r, it);
                }
                it
            }
            (LamSrc::Def(d), None) => {
                let ret = match &d.ret {
                    Some(te) => {
                        let env = &self.cxr().env;
                        let (module, generics) = (env.module, env.generics.clone());
                        self.lower_ret_in(te, module, &generics)
                    }
                    None if d.body.returns_value() => self.open(span, u32::MAX),
                    None => UNIT,
                };
                if d.is_async { self.coro_type(ret) } else { ret }
            }
            (LamSrc::Name(e), h) if self.other_class(e, h.as_ref().map(|h| h.1)).is_some() => {
                self.other_class(e, h.as_ref().map(|h| h.1)).unwrap_or(ERROR)
            }
            (_, Some((_, r))) => *r,
            _ => self.open(span, u32::MAX),
        };
        // `lambda x, i=i: x + i` called with one argument: the default belongs to the closure.
        let mut fixed = vec![];
        self.frame().scopes.push(HashMap::default());
        if let LamSrc::Lambda { params, .. } = &src {
            for p in &params[count..] {
                let Some(e) = &p.default else { continue };
                let ty = p.ty.as_ref().map(|t| self.lower_type(t));
                let x = self.value(e, ty);
                let ty = ty.unwrap_or(x.ty);
                let x = self.coerce(x, ty, &Why::Assign(p.name.name.to_string()));
                let v = self.declare(&p.name.name, ty, p.name.span, VarKind::Block);
                self.flow().set_var(v);
                fixed.push(TStmt { kind: TS::Let(v, Some(x)), span });
            }
        }
        // Only a function of the program: how many arguments `print` gets does not matter to anybody else.
        let several = match &src {
            LamSrc::Name(e) if !self.cxr().env.is_std && self.any_params(&AnyFn::Expr(e)).is_some() => {
                let (least, most) = self.arity_of(e);
                most > least
            }
            _ => false,
        };
        let r = self.closure(src, params, ret, span);
        self.frame().scopes.pop();
        if several {
            self.some_arity.push(r.ty);
        }
        let TK::Lambda(id) = r.kind else { return r };
        self.lambdas[id.ix()].arity = arity;
        self.lambdas[id.ix()].or_none = or_none;
        self.check_ready(id);
        let ty = r.ty;
        if fixed.is_empty() { r } else { TExpr::new(TK::Block(fixed, r.boxed()), ty, span) }
    }

    /// Which function, class or builtin of the program `e` names.
    fn named_origin(&self, e: &ast::Expr) -> Option<String> {
        if let ast::ExprKind::Name(n) = &e.kind {
            match self.resolve(n) {
                super::exprs::Res::Fn(f) => return Some(origin_of(f)),
                super::exprs::Res::Var(v) => return self.local_origin(v),
                _ => {}
            }
        }
        if let (ast::ExprKind::Attr { obj, name, .. }, None) = (&e.kind, self.static_entry(e)) {
            // `Dog.speak`
            let d = self.static_entry(obj)?.ty?;
            return self.d.find_method(d, &name.name).map(|(_, fs)| origin_of(fs[0]));
        }
        let en = self.static_entry(e)?;
        if let Some(f) = en.funcs.first() {
            return Some(origin_of(*f));
        }
        let class = en.ty.map(|d| format!("class {}", d.0));
        class.or(en.ext.map(|x| format!("extern {}", x.0))).or(en.builtin.map(|_| super::calls::callee_name(e)))
    }

    /// A closure that calls the function in the variable `v`, one inside another function
    fn local_origin(&self, v: VarId) -> Option<String> {
        self.cxr().vars[v.ix()].def.map(|_| wear_ir::WRAPPER.into())
    }

    /// `__qualname__` of a declared function: `area`, `Shape.area`
    pub fn called(&self, f: FnId) -> String {
        let decl = self.d.func(f);
        if let Some(name) = &decl.marks.called {
            return name.to_string();
        }
        let name = crate::star_lambdas::shown(decl.name().split(['.', '@']).next().unwrap_or_default());
        match decl.owner {
            FnOwner::None => name.to_string(),
            FnOwner::Type(d) => [&self.d.ty(d).name, ".", name].concat(),
            FnOwner::Extend(e) => [super::calls::show_te(self.d.extends[e.ix()].ty).split('[').next().unwrap_or_default(), ".", name].concat(),
        }
    }

    /// The variable with the function whose name the closure has: `f` of `@wraps(f)`, and that of a closure that only calls `f`.
    fn named_after(&self, src: &LamSrc<'a>) -> Option<VarId> {
        match src {
            LamSrc::Method(v, _) => Some(*v).filter(|v| matches!(self.t.kind_ref(self.var_ty(*v)), TyK::Func(..))),
            LamSrc::Def(d) => {
                let n = crate::decls::wrapped_name(d)?;
                [super::calls::wrapped_text(d), n.clone()].iter().find_map(|n| match self.resolve(n) {
                    super::exprs::Res::Var(v) => Some(v),
                    _ => None,
                })
            }
            // A closure that calls such a function
            LamSrc::Name(ast::Expr { kind: ast::ExprKind::Name(n), .. }) => match self.resolve(n) {
                super::exprs::Res::Var(v) => self.cxr().vars[v.ix()].def.and_then(crate::decls::wrapped_name).map(|_| v),
                _ => None,
            },
            _ => None,
        }
    }

    /// `__qualname__` of a function value that is made here
    fn called_by(&mut self, src: &LamSrc<'a>) -> String {
        let e = match src {
            LamSrc::Lambda { body: LambdaBody::Expr(e), .. } if raw_function(e).is_some() => raw_function(e).unwrap_or(e),
            LamSrc::Lambda { .. } => return self.called_here("<lambda>"),
            LamSrc::Gen { .. } => return self.called_here("<genexpr>"),
            LamSrc::Def(d) => return self.local_called(d),
            LamSrc::Method(v, name) => {
                let ty = self.var_ty(*v);
                return self.find_method(ty, name, None).map_or(name.to_string(), |(f, _)| self.called(f));
            }
            LamSrc::Name(e) | LamSrc::Any(AnyFn::Expr(e)) => *e,
            LamSrc::Any(_) => return self.called_here("<lambda>"),
        };
        if let ast::ExprKind::Name(n) = &e.kind {
            match self.resolve(n) {
                super::exprs::Res::Fn(f) => return self.called(f),
                super::exprs::Res::Var(v) => {
                    if let Some(l) = self.cxr().made.get(&v).and_then(|l| self.lambdas.get(l.ix())) {
                        return l.called.clone();
                    }
                }
                _ => {}
            }
        }
        let text = super::calls::callee_name(e);
        if let Some(en) = self.static_entry(e) {
            let last = text.rsplit('.').next().unwrap_or_default();
            return match (en.funcs.first(), en.ty) {
                (Some(f), _) => self.called(*f),
                (_, Some(d)) => self.d.ty(d).name.to_string(),
                _ => last.to_string(),
            };
        }
        if let ast::ExprKind::Attr { obj, name, .. } = &e.kind {
            // `Dog.speak`, perhaps of a class above `Dog`
            let d = self.static_entry(obj).and_then(|en| en.ty);
            if let Some((_, fs)) = d.and_then(|d| self.d.find_method(d, &name.name)) {
                return self.called(fs[0]);
            }
        }
        text
    }

    /// `__qualname__` of a function inside the one that is checked now
    pub(super) fn local_called(&self, d: &ast::FuncDef) -> String {
        match crate::decls::called_mark(d) {
            Some(n) if &*n != crate::named_lambdas::LAMBDA => n.to_string(),
            Some(n) => self.called_here(&n),
            None if let Some(f) = self.wrapped_function(d) => self.called(f),
            None => self.called_here(crate::star_lambdas::shown(d.name.name.split(['.', '@']).next().unwrap_or_default())),
        }
    }

    /// `@wraps(add)` with a function of the module
    fn wrapped_function(&self, d: &ast::FuncDef) -> Option<FnId> {
        match self.resolve(crate::decls::wrapped_name(d)?) {
            super::exprs::Res::Fn(f) => Some(f),
            super::exprs::Res::Entry(en) if en.var.is_none() => en.funcs.first().copied(),
            _ => None,
        }
    }

    /// `name` in the function that is checked now: `outer.<locals>.name`
    pub fn called_here(&self, name: &str) -> String {
        let cx = self.cxr();
        let outer = match (cx.env.frames.iter().rev().find_map(|f| f.lambda), &self.insts[cx.inst.ix()].kind) {
            (Some(l), _) => self.lambdas[l.ix()].called.clone(),
            (None, InstKind::Fn(f)) => self.called(*f),
            _ => return name.to_string(),
        };
        format!("{outer}.<locals>.{name}")
    }

    /// `e` names a class without type parameters: the type of its objects, unless they can be
    /// returned as `want`.
    fn other_class(&mut self, e: &ast::Expr, want: Option<Ty>) -> Option<Ty> {
        let d = self.static_entry(e)?.ty?;
        let decl = self.d.ty(d);
        if decl.kind != crate::decls::TypeKind::Class || !decl.generics.is_empty() {
            return None;
        }
        let class = self.t.mk(TyK::Nom(d, Rc::from([])));
        match want {
            Some(w) if self.t.open_var(w).is_none() && (!self.is_class(w) || self.upcast_path(class, w).is_some()) => None,
            _ => Some(class),
        }
    }

    /// Checks the closure now if its parameter types are known, else later.
    pub fn check_ready(&mut self, id: LamId) {
        if self.is_ready(id) {
            self.check_lambda(id);
        } else {
            self.pending.push(id);
        }
    }

    /// The closure itself, not checked yet.
    pub fn closure(&mut self, src: LamSrc<'a>, params: Vec<Ty>, ret: Ty, span: Span) -> TExpr {
        let name = match &src {
            LamSrc::Lambda { .. } => "lambda".to_string(),
            LamSrc::Gen { .. } => "generator".to_string(),
            LamSrc::Def(d) => d.name.name.to_string(),
            LamSrc::Name(e) => super::calls::callee_name(e),
            LamSrc::Method(_, n) => n.to_string(),
            LamSrc::Any(_) => "function".into(),
        };
        // `self` inside `__init__`: the closure may use the whole object later.
        if self.cxr().init.is_some() && self.mentions_self(&src) {
            if self.cxr().init.as_ref().is_some_and(|i| i.struct_fields.is_some()) {
                self.err(
                    span,
                    "a function inside the `__init__` of a struct cannot use `self`",
                    "fungsi di dalam `__init__` milik struct tidak bisa memakai `self`",
                );
                return TExpr::error(span);
            }
            self.self_escapes(span);
        }
        let flow = self.cxr().flow.clone();
        // The closure may run after the variable has changed.
        let writes = self.cxr().writes().clone();
        let now = std::mem::replace(self.flow(), flow);
        self.doubt_unless(|s, p| {
            p.is_own()
                && match p.root {
                    Root::Var(v) => {
                        let info = &s.cxr().vars[v.ix()];
                        let n = writes.names.get(&info.name).copied().unwrap_or(0);
                        info.kind == VarKind::Temp || n <= u32::from(info.kind != VarKind::Param)
                    }
                    Root::Glob(_) => false,
                }
        });
        let flow = std::mem::replace(self.flow(), now);
        let ty = self.t.func(params.clone(), ret);
        let origin = match &src {
            // A closure that converts what the function gives
            LamSrc::Method(v, _) if matches!(self.t.kind_ref(self.var_ty(*v)), TyK::Func(..)) => Some(wear_ir::WRAPPER.into()),
            LamSrc::Method(_, n) | LamSrc::Any(AnyFn::Method(_, n)) => Some(format!(".{n}")),
            LamSrc::Name(e) | LamSrc::Any(AnyFn::Expr(e)) => self.named_origin(e),
            LamSrc::Any(AnyFn::Local(v)) => self.local_origin(*v),
            LamSrc::Any(AnyFn::Value(_)) => Some(wear_ir::WRAPPER.into()),
            _ => None,
        };
        let called = self.called_by(&src);
        let called_as = self.named_after(&src);
        let env = Rc::new((self.cxr().env.clone(), flow));
        let id = LamId(self.lambdas.len() as u32);
        self.lambdas.push(Lam {
            src,
            ctx: self.cur,
            params,
            param_vars: vec![],
            ret,
            state: LamState::Pending,
            env: Some(env),
            writes: None,
            diags: vec![],
            span,
            name,
            arity: None,
            or_none: false,
            origin,
            called,
            called_as,
            version: 0,
        });
        TExpr::new(TK::Lambda(id), ty, span)
    }

    /// Parameter types that the declaration of a named method gives, for calls with `count`
    /// arguments.
    fn declared_params(&mut self, src: &LamSrc<'a>, count: usize) -> Vec<Option<Ty>> {
        let (ty, name, mut out) = match src {
            LamSrc::Method(v, name) => (self.var_ty(*v), name.clone(), vec![]),
            LamSrc::Name(ast::Expr { kind: ast::ExprKind::Attr { obj, name, .. }, .. }) => {
                let Some(t) = self.basic_type(obj) else { return vec![] };
                (t, name.name.clone(), vec![Some(t)])
            }
            _ => return vec![],
        };
        let Some((f, owner)) = self.find_method(ty, &name, count.checked_sub(out.len())) else { return out };
        let decl = self.d.func(f);
        let (def, module, is_std): (&'a ast::FuncDef, _, _) = (decl.def, decl.module, decl.is_std);
        if !def.generics.is_empty() {
            return out;
        }
        let skip = usize::from(decl.has_self());
        let env = self.owner_generics(f, owner);
        for p in &def.params[skip..] {
            let ty = p.ty.as_ref().map(|t| self.lower_type_in(t, module, &env));
            // `"".join` also takes a tuple or a text: the first call decides.
            let any = is_std && ty.is_some_and(|t| matches!(self.t.kind_ref(t), TyK::List(_) | TyK::Set(_)));
            out.push(ty.filter(|_| !any));
        }
        out
    }

    fn mentions_self(&self, src: &LamSrc<'a>) -> bool {
        match src {
            LamSrc::Lambda { params, body } => scan::free_in_lambda(params, body).contains("self"),
            LamSrc::Def(d) => scan::free_names(&d.params, &d.body).contains("self"),
            LamSrc::Gen { elt, clauses, .. } => scan::free_in_comp(elt, clauses).contains("self"),
            _ => false,
        }
    }

    /// Smallest and largest number of arguments a named function takes.
    pub(super) fn arity_of(&mut self, e: &'a ast::Expr) -> (usize, usize) {
        let of = |s: &Self, fs: &[FnId]| {
            let all = fs.iter().map(|f| s.d.func(*f).arity());
            all.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))).unwrap_or((1, 1))
        };
        if let ast::ExprKind::Name(n) = &e.kind {
            match self.resolve(n) {
                super::exprs::Res::Fn(f) => return of(self, &[f]),
                super::exprs::Res::Var(v) => {
                    if let Some(d) = self.cxr().vars[v.ix()].def {
                        return (d.params.iter().filter(|p| p.default.is_none()).count(), d.params.len());
                    }
                }
                _ => {}
            }
        }
        let obj = match &e.kind {
            ast::ExprKind::Index { obj, .. } => obj,
            _ => e,
        };
        if let ast::ExprKind::Attr { obj, name, .. } = &e.kind {
            if let Some(t) = self.basic_type(obj) {
                return self.find_method(t, &name.name, None).map_or((1, 1), |(f, _)| {
                    let (a, b) = self.d.func(f).arity();
                    (a + 1, b + 1)
                });
            }
        }
        if let Some(en) = self.static_entry(obj) {
            if !en.funcs.is_empty() {
                return of(self, &en.funcs);
            }
            if let Some(d) = en.ty {
                return match self.d.find_method(d, "__init__") {
                    Some((_, fs)) => of(self, fs),
                    None => {
                        let first = d;
                        let mut at = Some(d);
                        let mut n = (0, 0);
                        while let Some(d) = at {
                            let fields = &self.d.ty(d).fields;
                            let needed = |f: &&crate::decls::FieldDecl| f.default.is_none() && self.d.new_default(first, &f.name).is_none();
                            n.0 += fields.iter().filter(needed).count();
                            n.1 += fields.len();
                            at = self.d.ty(d).base_decl;
                        }
                        n
                    }
                };
            }
            if let Some(x) = en.ext {
                let n = self.d.externs[x.ix()].def.params.len();
                return (n, n);
            }
            let any = matches!(en.builtin, Some(crate::decls::Bi::Print | crate::decls::Bi::Eprint));
            return (1, if any { usize::MAX } else { 1 });
        }
        if let ast::ExprKind::Attr { obj, name, .. } = &e.kind {
            if let Some(d) = self.static_entry(obj).and_then(|en| en.ty) {
                if let Some(v) = self.d.ty(d).variants.iter().find(|v| v.is_named(&name.name)) {
                    return (v.fields.len(), v.fields.len());
                }
                if let Some((_, fs)) = self.d.find_method(d, &name.name) {
                    // `Dog.speak` takes the dog first.
                    let (a, b) = of(self, fs);
                    let me = usize::from(!self.d.func(fs[0]).is_static);
                    return (a + me, b + me);
                }
            }
        }
        if let ast::ExprKind::Name(n) = &e.kind {
            for en in self.d.scopes[self.cxr().env.module.0 as usize].values() {
                if let Some(v) = en.ty.and_then(|d| self.d.ty(d).variants.iter().find(|v| v.is_named(n))) {
                    return (v.fields.len(), v.fields.len());
                }
            }
        }
        (1, 1)
    }

    /// A type of the language that can be called without an argument: `list`, `int`.
    pub(super) fn makes_empty(&self, e: &ast::Expr) -> bool {
        use crate::decls::Bi;
        let ast::ExprKind::Name(n) = &e.kind else { return false };
        let Some(en) = self.static_entry(e) else { return false };
        let library = |f: &FnId| self.d.func(*f).module == crate::modules::PRELUDE;
        matches!(en.builtin, Some(Bi::Str | Bi::Int(_) | Bi::Float | Bi::Bool)) || matches!(&**n, "list" | "dict" | "set" | "tuple") && en.funcs.iter().all(library)
    }

    fn is_ready(&self, id: LamId) -> bool {
        let l = &self.lambdas[id.ix()];
        l.arity.is_none() && l.params.iter().all(|p| self.t.open_var(*p).is_none())
    }

    /// Checks the waiting closures whose parameter types are known by now.
    pub fn force_lambdas(&mut self) {
        while let Some(i) = (0..self.pending.len()).find(|&i| self.is_ready(self.pending[i])) {
            let id = self.pending.remove(i);
            self.check_lambda(id);
        }
    }

    /// End of a function body: nothing can fix the remaining parameter types any more.
    pub(super) fn finish_lambdas(&mut self) {
        for l in &self.pending {
            if self.lambdas[l.ix()].ctx == self.cur {
                self.lambdas[l.ix()].arity = None;
            }
        }
        self.force_lambdas();
        let (stuck, rest): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.pending).into_iter().partition(|l| self.lambdas[l.ix()].ctx == self.cur);
        self.pending = rest;
        for id in stuck {
            let lam = &self.lambdas[id.ix()];
            let (span, ty) = (lam.span, lam.params.iter().copied().find(|p| self.t.open_var(*p).is_some()));
            let idle = ty.is_some_and(|t| self.is_idle(t, self.lam_trace(id), self.cur, span));
            if !idle && ty.is_some_and(|t| self.put_off(t, span)) {
                self.lambdas[id.ix()].state = LamState::Done(vec![]);
                continue;
            }
            // No call ever gave it an argument, so it never runs.
            self.check_closure(id, true);
        }
        let mut diags = vec![];
        for i in self.cxr().first_lam..self.lambdas.len() {
            if self.lambdas[i].ctx == self.cur {
                diags.append(&mut self.lambdas[i].diags);
            }
        }
        self.cx().diags.extend(diags);
    }

    fn check_lambda(&mut self, id: LamId) {
        let lam = &self.lambdas[id.ix()];
        let (ctx, span, ty) = (lam.ctx, lam.span, lam.params.first().copied());
        let idle = ty.is_some_and(|t| self.is_idle(t, self.lam_trace(id), ctx, span));
        self.check_closure(id, idle);
    }

    /// Like `share_cached_ret`: `f.raw` inside the closure `f` with `@cache`.
    fn share_nested_ret(&mut self, name: &str, ret: Ty) {
        let Some(outer) = name.strip_suffix(".raw") else { return };
        let Some((f, around)) = self.cxr().env.frames.last().and_then(|f| Some((f.lambda?, f.ret.ty))) else { return };
        if matches!(&self.lambdas[f.ix()].src, LamSrc::Def(d) if &*d.name.name == outer) {
            self.t.unify(around, ret);
        }
    }

    /// `idle`: nobody calls it, so the types of its parameters stay unknown. Like in a function that
    /// nobody calls only the names are looked up.
    fn check_closure(&mut self, id: LamId, idle: bool) {
        // The body runs later: an object that it makes is no part of the default that is being checked.
        let defaults = std::mem::take(&mut self.defaults);
        let count = self.outer_defaults.len();
        self.outer_defaults.extend(&defaults);
        self.check_closure_body(id, idle);
        self.outer_defaults.truncate(count);
        self.defaults = defaults;
    }

    fn check_closure_body(&mut self, id: LamId, idle: bool) {
        let lam = &mut self.lambdas[id.ix()];
        lam.state = LamState::Checking;
        self.lam_log.push(id);
        let lam = &self.lambdas[id.ix()];
        let (src, params, ret, span, name) = (lam.src.clone(), lam.params.clone(), lam.ret, lam.span, lam.name.clone());
        let Some(saved) = lam.env.clone() else { return };
        let (env, flow) = (*saved).clone();
        let cur = std::mem::replace(&mut self.cur, lam.ctx);
        let c = self.cx();
        let old = (
            std::mem::replace(&mut c.env, env),
            std::mem::replace(&mut c.flow, flow),
            std::mem::take(&mut c.loops),
            std::mem::take(&mut c.caught),
            c.init.take(),
            std::mem::take(&mut c.in_finally),
        );
        let first_diag = c.diags.len();
        let names: Vec<Name> = match &src {
            LamSrc::Lambda { params: ps, .. } => ps[..params.len()].iter().map(|p| p.name.name.clone()).collect(),
            LamSrc::Def(d) => d.params.iter().map(|p| p.name.name.clone()).collect(),
            _ => (0..params.len()).map(|i| format!("a{i}").into()).collect(),
        };
        let plain = match &src {
            LamSrc::Lambda { body: LambdaBody::Block(b), .. } => {
                let mut plain = self.own_locals(b, &names);
                // A lambda in top-level code changes the variables of that code.
                if self.in_top_level() {
                    let module = self.cxr().env.module;
                    plain.retain(|n, _| match self.resolve(n) {
                        super::exprs::Res::Entry(e) => e.var.is_none_or(|g| self.d.globals[g.ix()].module != module),
                        _ => true,
                    });
                }
                plain
            }
            LamSrc::Def(d) => self.own_locals(&d.body, &names),
            LamSrc::Lambda { body: LambdaBody::Expr(e), .. } => {
                // `:=` in a lambda makes a variable of the lambda.
                let mut found = vec![];
                scan::walrus_names(e, &mut found);
                found.into_iter().filter(|f| !names.contains(&f.0)).collect()
            }
            _ => HashMap::default(),
        };
        self.lambdas[id.ix()].writes = match &src {
            LamSrc::Lambda { body: LambdaBody::Block(b), .. } => Some(Rc::new(scan::writes(b))),
            LamSrc::Def(d) => Some(d.body.writes().clone()),
            _ => None,
        };
        if let LamSrc::Def(d) = &src {
            self.share_nested_ret(&d.name.name, ret);
        }
        let globals = HashSet::default();
        let gen = match &src {
            LamSrc::Lambda { body: LambdaBody::Block(b), .. } => self.yield_type(scan::yields(b), ret),
            LamSrc::Def(d) => self.yield_type(d.body.yields(), ret),
            LamSrc::Gen { .. } => self.iter_elem(ret),
            _ => None,
        };
        let is_async = matches!(&src, LamSrc::Def(d) if d.is_async);
        let ret = if is_async && gen.is_none() { self.awaited_ret(ret) } else { ret };
        // An annotated element type is never open.
        let inferred = self.t.open_var(ret).is_some() || gen.is_some_and(|t| self.t.open_var(t).is_some());
        let written = match &src {
            LamSrc::Def(d) => self.written_result(d.ret.as_ref()),
            _ => None,
        };
        let ret_info = Ret { ty: ret, inferred, written, first: None, ended: None, gen, is_async, undecided: false };
        let frame = Frame { scopes: vec![HashMap::default()], plain: Rc::new(plain), globals, lambda: Some(id), ret: ret_info };
        self.cx().env.frames.push(frame);
        let mut vars = vec![];
        for (i, t) in params.iter().enumerate() {
            let at = match &src {
                LamSrc::Lambda { params, .. } => params[i].name.span,
                LamSrc::Def(d) => d.params[i].name.span,
                _ => span,
            };
            let v = match &src {
                LamSrc::Gen { head, .. } => Self::gen_head_vars(head)[i],
                LamSrc::Name(_) | LamSrc::Method(..) | LamSrc::Any(_) => self.declare(&names[i], *t, at, VarKind::Temp),
                _ => self.declare(&names[i], *t, at, VarKind::Param),
            };
            self.flow().set_var(v);
            vars.push(v);
        }
        self.lambdas[id.ix()].param_vars = vars.clone();
        let typed = |s: &Self| -> Vec<CallArg<'a>> {
            vars.iter().zip(&params).map(|(v, t)| CallArg { name: None, value: Av::T(TExpr::new(TK::Var(*v), s.t.shallow(*t), span)) }).collect()
        };
        let body = match &src {
            _ if idle => {
                self.check_closure_names(&src);
                let text = super::exprs::str_lit("a function was called that nobody calls", span).boxed();
                let mut out = vec![TStmt { kind: TS::Expr(TExpr::new(TK::Stop(Stop::Assert, text), NEVER, span)), span }];
                let compared = match &src {
                    LamSrc::Method(v, _) => Some(*v),
                    LamSrc::Name(ast::Expr { kind: ast::ExprKind::Name(n), .. }) => match self.resolve(n) {
                        super::exprs::Res::Var(v) => Some(v).filter(|v| self.cxr().vars[v.ix()].def.is_some()),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(v) = &compared {
                    // Comparing it needs the object or the function.
                    let object = self.read_var(*v, span, false);
                    let v = self.declare(&"object".into(), object.ty, span, VarKind::Temp);
                    out.insert(0, TStmt { kind: TS::Let(v, Some(object)), span });
                }
                out
            }
            // `lambda: start() if on else None`
            LamSrc::Lambda { body: LambdaBody::Expr(e), .. }
                if *self.t.kind_ref(ret) == TyK::Unit && matches!(e.kind, ast::ExprKind::Cond { .. } | ast::ExprKind::Tuple(_) | ast::ExprKind::List(_)) =>
            {
                self.expr_stmt(e, e.span)
            }
            LamSrc::Lambda { body: LambdaBody::Expr(e), .. } => {
                let want = (self.t.open_var(ret).is_none() && ret != UNIT).then_some(ret);
                let x = self.expr(e, want);
                self.lambda_result(x, ret)
            }
            LamSrc::Lambda { body: LambdaBody::Block(b), .. } => {
                let mut ss = self.block(b);
                self.block_result(&mut ss, &name, span, scan::returns_value(b));
                ss
            }
            LamSrc::Def(d) => {
                let mut ss = self.block(&d.body);
                self.block_result(&mut ss, &name, d.name.span, d.body.returns_value());
                self.known_to_loop(ss, d)
            }
            LamSrc::Gen { elt, clauses, head } => self.gen_exp_body(elt, clauses, head, gen.unwrap_or(ERROR)),
            LamSrc::Name(e) => {
                let args = typed(self);
                let want = (self.t.open_var(ret).is_none() && ret != UNIT).then_some(ret);
                let x = self.call_args(span, e, args, want);
                self.lambda_result(x, ret)
            }
            LamSrc::Any(f) => {
                let [args, names] = [0, 1].map(|i| TExpr::new(TK::Var(vars[i]), params[i], span));
                self.any_body(f, args, names, span)
            }
            LamSrc::Method(v, m) => {
                let args = typed(self);
                let o = self.read_var(*v, span, false);
                let x = match self.t.get(o.ty) {
                    // A function value of another type, see `try_coerce_plain`.
                    TyK::Func(..) => self.call_value(o, m, args, span),
                    TyK::Nom(..) if self.is_json(o.ty) && &**m == "__call__" => self.call_value(o, m, args, span),
                    _ => self.method_call(o, m, span, args, None, span),
                };
                self.lambda_result(x, ret)
            }
        };
        let c = self.cx();
        let mut diags = c.diags.split_off(first_diag);
        if matches!(src, LamSrc::Name(_) | LamSrc::Method(..)) {
            diags.iter_mut().filter(|d| d.span == span).for_each(|d| tell_count(d, params.len()));
        }
        (c.env, c.flow, c.loops, c.caught, c.init, c.in_finally) = old;
        self.cur = cur;
        let lam = &mut self.lambdas[id.ix()];
        lam.diags = diags;
        lam.state = LamState::Done(body);
    }

    fn check_closure_names(&mut self, src: &LamSrc<'a>) {
        let free = match src {
            LamSrc::Def(d) => scan::unbound_names(&d.params, &d.body),
            LamSrc::Lambda { params, body: LambdaBody::Block(b) } => scan::unbound_names(params, b),
            LamSrc::Lambda { params, body: LambdaBody::Expr(e) } => scan::unbound_in_expr(params, e),
            _ => return,
        };
        let module = self.cxr().env.module;
        for (name, span) in free {
            if !self.is_name_of(&name, module) && matches!(self.resolve(&name), super::exprs::Res::None) {
                self.unknown_name(&name, span, false);
            }
        }
    }

    /// Names that the body of a local function creates; names of the enclosing function are not
    /// among them, because assigning to those changes the outer variable.
    fn own_locals(&self, body: &ast::Block, params: &[Name]) -> HashMap<Name, Span> {
        let mut plain = scan::plain_locals(body, params, false);
        plain.retain(|n, _| !matches!(self.resolve(n), super::exprs::Res::Var(_) | super::exprs::Res::Later(_)));
        plain
    }

    /// No function lies between this code and the top level, only lambdas.
    fn in_top_level(&self) -> bool {
        let c = self.cxr();
        matches!(self.insts[c.inst.ix()].kind, InstKind::Module(_))
            && c.env.frames.iter().all(|f| f.lambda.is_none_or(|l| matches!(self.lambdas[l.ix()].src, LamSrc::Lambda { .. })))
    }

    /// Body of a closure that is a single expression.
    fn lambda_result(&mut self, x: TExpr, ret: Ty) -> TBlock {
        let span = x.span;
        self.note_wrong_result(x.ty, ret);
        let (ret, open) = (self.t.shallow(ret), ret);
        if self.t.open_var(ret).is_some() {
            match self.t.get(x.ty) {
                TyK::Unit | TyK::Never => {
                    self.t.unify(ret, UNIT);
                }
                TyK::Error => {
                    self.t.unify(ret, ERROR);
                }
                _ => {
                    let x = self.none_is_optional(x);
                    let x = self.coerce(x, ret, &Why::Value);
                    return vec![TStmt { kind: TS::Return(Some(x)), span }];
                }
            }
            return vec![TStmt { kind: TS::Expr(x), span }];
        }
        if *self.t.kind_ref(ret) == TyK::Unit {
            let written = self.frame().lambda.is_some_and(|l| matches!(self.lambdas[l.ix()].src, LamSrc::Lambda { .. }));
            if written && self.coro_result(x.ty).is_some() && !self.cxr().env.is_std {
                self.never_awaited(x.ty, span);
            }
            if self.value_or_none(x.ty, open, span) {
                return vec![];
            }
            return vec![TStmt { kind: TS::Expr(x), span }];
        }
        if let (TyK::Unit, TyK::Optional(_)) = (self.t.get(x.ty), self.t.get(ret)) {
            let none = TExpr::new(TK::None, ret, span);
            return vec![TStmt { kind: TS::Expr(x), span }, TStmt { kind: TS::Return(Some(none)), span }];
        }
        if *self.t.kind_ref(x.ty) == TyK::Unit && self.value_or_none(ret, open, span) {
            return vec![];
        }
        // `{"add": lambda a, b: a + b, "div": divide}` where `divide` gives a number or a text
        let any = !self.strict && !self.cxr().env.is_std && self.is_json(x.ty) && !self.is_json(ret) && self.is_inferred(open);
        if any && self.widen(x.ty, open, &Why::Element, span) {
            return vec![];
        }
        let x = self.coerce(x, open, &Why::Return("lambda".into()));
        vec![TStmt { kind: TS::Return(Some(x)), span }]
    }

    fn block_result(&mut self, body: &mut TBlock, name: &str, at: Span, returns: bool) {
        let ret = self.frame().ret.clone();
        if ret.gen.is_some() {
            return;
        }
        if !returns && self.t.open_var(ret.ty).is_some() {
            self.t.unify(ret.ty, UNIT);
        }
        if !self.cxr().flow.dead {
            self.fall_off(body, name, at, &ret);
        }
    }
}

/// `f.raw` of `lambda x: f.raw(x)`, which a decorator gets for a function without types
pub(super) fn raw_function(e: &ast::Expr) -> Option<&ast::Expr> {
    match &e.kind {
        ast::ExprKind::Call { callee, .. } => match &callee.kind {
            ast::ExprKind::Name(n) if n.ends_with(".raw") || n.ends_with(".none") => Some(callee),
            _ => None,
        },
        _ => None,
    }
}
