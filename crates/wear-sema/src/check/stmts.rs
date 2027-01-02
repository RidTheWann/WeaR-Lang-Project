//! Statements: assignments, control flow, returns, errors; and the checks of code nobody calls.

use crate::attr_hooks::{hook, GET, SET};
use super::calls::{default_name, wrapped_text, is_pure, Av, CallArg};
use super::exprs::*;
use super::expected::Raised;
use super::things::Unfit;
use super::*;
use wear_ir::{BinOp, Builtin};
use wear_syntax::ast::{Block, DeclKind, Expr, ExprKind, Handler, Ident, Stmt, StmtKind};

/// Where an assignment stores its value.
pub(super) enum Dest {
    Place {
        place: TExpr,
        name: String,
        /// Field of the object that `__init__` is filling in.
        init: Option<u32>,
    },
    /// The variable so far only held `none` (a parameter nobody passed): it gets a new type.
    Rebind(Name, Span),
    SetItem(TExpr, TExpr),
    /// `xs[a:b:c]` of a list
    SetSlice(TExpr, Vec<TExpr>),
    /// `obj.name` where `name` is a property with a setter.
    Setter(TExpr, Setter),
    /// `state["player"].hp` where the value of any kind can be an object of several types that have it.
    Things(TExpr, Vec<Ty>, Ident),
    /// This expression raises an error, see `expected.rs`.
    Raise(TExpr),
    /// Already reported.
    Bad,
}

impl Dest {
    fn raise(x: TExpr) -> Dest {
        if matches!(x.kind, TK::Error) { Dest::Bad } else { Dest::Raise(x) }
    }
}

pub(super) struct Setter {
    /// The name the method is found under.
    key: Ident,
    /// Type of the parameter, if it is annotated.
    ty: Option<Ty>,
    /// In `__init__`: the fields of `self` it assigns.
    init: Option<Vec<u32>>,
}

/// The value that `with x as y` gives to `y`, as the parser writes it.
fn is_with(value: &Expr) -> bool {
    match &value.kind {
        ExprKind::Await(x) => is_with(x),
        ExprKind::Call { callee, .. } => matches!(&callee.kind, ExprKind::Attr { name, .. } if matches!(&*name.name, "__enter" | "__aenter")),
        _ => false,
    }
}

/// `except:` and `except BaseException:` catch `SystemExit` and `KeyboardInterrupt`, too.
fn takes_all(h: &Handler) -> bool {
    h.types.is_empty() || h.types.iter().any(is_base_exception)
}

fn is_base_exception(t: &ast::TypeExpr) -> bool {
    matches!(&t.kind, ast::TypeExprKind::Name { path, .. } if path.last().is_some_and(|n| &*n.name == "BaseException"))
}

fn st(kind: TS, span: Span) -> TStmt {
    TStmt { kind, span }
}

impl<'a> Checker<'a> {
    // -------------------------------------------------------------- blocks

    pub(super) fn at_module_top(&self) -> bool {
        let c = self.cxr();
        c.env.frames.len() == 1
            && c.env.frames[0].scopes.len() == 2
            && matches!(self.insts[c.inst.ix()].kind, InstKind::Module(_))
    }

    pub fn block(&mut self, b: &'a Block) -> TBlock {
        self.frame().scopes.push(HashMap::default());
        let mut out = vec![];
        if !self.at_module_top() {
            self.local_functions(b);
        }
        // `__getattr__` for one name need not reach all of the method.
        let for_name = matches!(self.insts[self.cxr().inst.ix()].kind, InstKind::Fn(f) if self.d.func(f).name().contains(' '));
        let mut warned = self.cxr().env.is_std || self.cxr().skipping;
        for s in b {
            if !self.cxr().flow.dead {
                out.extend(self.stmt(s));
                continue;
            }
            if self.cxr().quiet || for_name {
                // `if isinstance(x, list): return ...` was decided by the type of `x`: the rest is
                // the other branch, which may not fit.
                continue;
            }
            // A mistake that a handler waits for has its own warning.
            warned |= matches!(out.last(), Some(TStmt { kind: TS::Expr(x), .. }) if self.is_mistake(x));
            // `self.quit(); return none`, which `getattr(self, name)` made of a method that always raises
            warned |= out.last().is_some_and(|l| l.span == s.span);
            if !warned && !matches!(s.kind, StmtKind::Pass | StmtKind::Func(_)) {
                self.diag(Diag::warning(s.span, "this code is never reached", "kode ini tidak pernah dijalankan"));
            }
            warned = true;
            // Checked all the same, but not compiled.
            let outer = std::mem::replace(&mut self.cx().skipping, true);
            self.stmt(s);
            self.cx().skipping = outer;
            self.flow().dead = true;
        }
        self.frame().scopes.pop();
        out
    }

    /// Functions defined in a block are known in the whole block. Those that use no variables of
    /// the enclosing function are ordinary functions; the others become closures.
    fn local_functions(&mut self, b: &'a Block) {
        let defs: Vec<&'a Rc<ast::FuncDef>> =
            b.iter().filter_map(|s| if let StmtKind::Func(f) = &s.kind { Some(f) } else { None }).collect();
        if defs.is_empty() {
            return;
        }
        let mut seen: HashMap<Name, Span> = HashMap::default();
        for f in &defs {
            if let Some(first) = seen.insert(f.name.name.clone(), f.name.span) {
                self.diag(
                    Diag::error(
                        f.name.span,
                        format!("function `{}` is defined twice", f.name.name),
                        format!("fungsi `{}` didefinisikan dua kali", f.name.name),
                    )
                    .note(first, "first defined here", "pertama kali didefinisikan di sini"),
                );
            }
            if f.export {
                self.err(f.name.span, "only top-level functions can be exported", "hanya fungsi tingkat atas yang bisa diekspor");
            }
        }
        let free: Vec<HashSet<Name>> = defs.iter().map(|f| scan::free_names(&f.params, &f.body)).collect();
        let names: Vec<Name> = defs.iter().map(|f| f.name.name.clone()).collect();
        // `var n = 0` before the function.
        let mut declared = vec![];
        for s in b.iter() {
            if let StmtKind::Decl { target, .. } = &s.kind {
                scan::target_names(target, &mut declared);
            }
        }
        let uses_outer = |s: &Self, n: &Name| match s.resolve(n) {
            _ if declared.iter().any(|d| d.0 == *n) => true,
            Res::Var(_) | Res::Later(_) => true,
            _ => &**n == "self" && s.cxr().env.self_ty.is_some(),
        };
        // Variables of this very block that are declared with `var` or `const` above the function.
        let mut above: HashSet<Name> = HashSet::default();
        let mut declared = vec![];
        for s in b {
            match &s.kind {
                StmtKind::Decl { target, .. } => {
                    let mut found = vec![];
                    scan::target_names(target, &mut found);
                    above.extend(found.into_iter().map(|n| n.0));
                }
                StmtKind::Func(_) => declared.push(above.clone()),
                _ => {}
            }
        }
        let outer = |f: &HashSet<Name>, above: &HashSet<Name>| {
            f.iter().any(|n| !names.contains(n) && (above.contains(n) || uses_outer(self, n)))
        };
        let mut closes: Vec<bool> = free.iter().zip(&declared).map(|(f, above)| outer(f, above)).collect();
        loop {
            let spread = |i: usize| free[i].iter().any(|n| names.iter().zip(&closes).any(|(m, c)| m == n && *c));
            let Some(i) = (0..defs.len()).find(|&i| !closes[i] && spread(i)) else { break };
            closes[i] = true;
        }
        let env = &self.cxr().env;
        let (module, is_std, generics) = (env.module, env.is_std, env.generics.clone());
        let mut funcs: HashMap<Name, FnId> = HashMap::default();
        for f in &env.frames {
            for s in &f.scopes {
                for (n, b) in s {
                    match b {
                        Binding::Fn(id) => funcs.insert(n.clone(), *id),
                        Binding::Var(_) | Binding::Glob(_) => funcs.remove(n),
                    };
                }
            }
        }
        let mut next = self.d.fns.len() as u32;
        for (i, n) in names.iter().enumerate() {
            if !closes[i] {
                funcs.insert(n.clone(), FnId(next));
                next += 1;
            }
        }
        let nested = Rc::new(NestedEnv { funcs, generics });
        for (i, f) in defs.iter().enumerate() {
            if !closes[i] {
                let id = FnId(self.d.fns.len() as u32);
                let nested = Some(nested.clone());
                let called = self.local_called(f).into();
                let marks = Marks { cache: has_mark(f, "cache"), called: Some(called), ..Marks::default() };
                self.d.fns.push(FnDecl { module, owner: FnOwner::None, def: f, is_static: false, marks, is_std, nested });
                self.frame().scopes.last_mut().expect("scope").insert(names[i].clone(), Binding::Fn(id));
            }
        }
        let mut made = vec![];
        for (i, f) in defs.iter().enumerate() {
            if closes[i] {
                let mut params = vec![];
                for p in &f.params {
                    params.push(match &p.ty {
                        Some(te) if !super::calls::any_values(p) => self.lower_type(te),
                        _ => self.open(p.name.span, 0),
                    });
                    if p.star || p.rest {
                        self.rest_places.insert(p.name.span);
                        self.rest_types.extend(params.last().filter(|_| p.ty.is_some() && !super::calls::any_values(p)));
                    }
                }
                let ret = self.local_ret(f, self.trace());
                let ty = self.t.func(params, ret);
                let v = self.declare(&names[i], ty, f.name.span, VarKind::Block);
                self.cx().vars[v.ix()].def = Some(f);
                self.has_open_locals |= !self.cxr().env.is_std && f.params.iter().any(|p| p.ty.is_none());
                made.push((v, f.name.span));
            }
        }
        // `def even(i): ... odd(i + 1) ...` before `def odd(i)`: fine as long as nothing between
        // the two uses any function of this block.
        let writes = self.cxr().writes.clone();
        let mut open: Vec<VarId> = vec![];
        for s in b {
            match &s.kind {
                StmtKind::Func(f) => {
                    let Some((v, _)) = made.iter().find(|m| m.1 == f.name.span) else { continue };
                    if !writes.names.contains_key(&f.name.name) {
                        open.iter().for_each(|o| self.cx().vars[o.ix()].friends.push(*v));
                    }
                    open.push(*v);
                }
                StmtKind::Assign { .. } | StmtKind::AugAssign { .. } | StmtKind::Expr(_)
                    if !names.iter().any(|n| scan::mentions_name(s, n)) => {}
                StmtKind::Pass => {}
                _ => open.clear(),
            }
        }
    }

    // ---------------------------------------------------------- statements

    fn stmt(&mut self, s: &'a Stmt) -> TBlock {
        let out = self.one_stmt(s);
        let c = self.cx();
        if c.stmt_first.is_empty() && c.stmt_last.is_empty() {
            return out;
        }
        let (first, last) = (std::mem::take(&mut c.stmt_first), std::mem::take(&mut c.stmt_last));
        first.into_iter().chain(out).chain(last).collect()
    }

    fn one_stmt(&mut self, s: &'a Stmt) -> TBlock {
        let span = s.span;
        match &s.kind {
            StmtKind::Expr(e) => {
                self.truths.insert(e.span);
                self.expr_stmt(e, span)
            }
            StmtKind::Decl { kind, target, ty, value } => self.decl_stmt(*kind, target, ty.as_ref(), value.as_ref(), span),
            StmtKind::Assign { targets, value } => self.assign_stmt(targets, value, span),
            StmtKind::AugAssign { op, target, value } => self.aug_assign(*op, target, value, span),
            StmtKind::If { branches, orelse } => self.if_stmt(branches, orelse.as_ref(), span),
            StmtKind::While { cond, body, orelse } => self.while_stmt(cond, body, orelse.as_ref(), span),
            StmtKind::For { target, iter, body, orelse } => self.for_stmt(target, iter, body, orelse.as_ref(), span),
            StmtKind::Match { subject, arms } => self.match_stmt(subject, arms, span),
            StmtKind::Return(e) => self.return_stmt(e.as_ref(), span),
            StmtKind::Yield(e) => self.yield_stmt(e.as_ref(), span),
            StmtKind::YieldFrom(e) => self.yield_from(e, span),
            StmtKind::Break | StmtKind::Continue => {
                let is_break = matches!(s.kind, StmtKind::Break);
                if !is_break {
                    self.next_round_of_loop();
                }
                let here = self.cxr().flow.clone();
                self.flow().dead = true;
                let Some(l) = self.cx().loops.last_mut() else {
                    let (en, id) = if is_break { ("break", "berhenti") } else { ("continue", "lanjut") };
                    self.err(
                        span,
                        format!("`{en}` is not inside a loop here (it cannot leave a `finally` block or a function)"),
                        format!("`{en}` (`{id}`) tidak berada di dalam perulangan (tidak bisa keluar dari blok `finally` atau fungsi)"),
                    );
                    return vec![];
                };
                if !is_break {
                    if l.sure {
                        l.nexts.push(here);
                    }
                    return vec![st(TS::Continue, span)];
                }
                l.breaks.push(here);
                let flag = l.flag.map(|v| st(TS::Assign(TExpr::new(TK::Var(v), BOOL, span), boolean(true, span)), span));
                flag.into_iter().chain([st(TS::Break, span)]).collect()
            }
            StmtKind::Pass => vec![],
            StmtKind::Raise(e, cause) => self.raise_stmt(e.as_ref(), cause.as_ref(), span),
            StmtKind::Try { body, handlers, orelse, finally } => {
                self.try_stmt(body, handlers, orelse.as_ref(), finally.as_ref(), span)
            }
            StmtKind::Del(e) => self.del_stmt(e, span),
            StmtKind::Assert { cond, msg } => self.assert_stmt(cond, msg.as_ref(), span),
            StmtKind::Global(names) => self.global_stmt(names),
            StmtKind::Nonlocal(_) => vec![],
            StmtKind::Func(f) => {
                if self.at_module_top() {
                    return vec![];
                }
                let Some(Binding::Var(v)) = self.frame().scopes.last().and_then(|s| s.get(&f.name.name)).copied() else {
                    return vec![];
                };
                let ty = self.var_ty(v);
                self.flow().set_var(v);
                let before = self.cxr().flow.clone();
                for w in self.cxr().vars[v.ix()].friends.clone() {
                    self.flow().set_var(w);
                }
                let mut out = self.local_defaults(f, ty);
                let x = self.lambda(LamSrc::Def(f), Some(ty), f.name.span);
                let mut after = before;
                std::mem::swap(self.flow(), &mut after);
                self.flow().gain(after);
                self.t.unify(ty, x.ty);
                self.first_version(v, &x);
                out.push(st(TS::Let(v, Some(x)), span));
                out
            }
            StmtKind::Class(c) if self.at_module_top() && crate::nested::is_inner(c) => vec![],
            StmtKind::Class(c) if self.at_module_top() => self.class_consts(c, span),
            StmtKind::Import(_)
            | StmtKind::Class(_)
            | StmtKind::Enum(_)
            | StmtKind::Extern(_)
            | StmtKind::Extend(_)
            | StmtKind::TypeAlias { .. }
            | StmtKind::Alias { .. } => {
                if !self.at_module_top() {
                    let (en, id) = match &s.kind {
                        StmtKind::Import(_) => ("imports are", "impor hanya"),
                        StmtKind::Class(c) if c.is_struct => ("structs are", "struct hanya"),
                        StmtKind::Class(_) => ("classes are", "kelas hanya"),
                        StmtKind::Enum(_) => ("enums are", "enum hanya"),
                        StmtKind::Extern(_) => ("extern functions are", "fungsi luar hanya"),
                        StmtKind::Extend(_) => ("`extend` blocks are", "blok `extend` hanya"),
                        _ => ("type names are", "nama tipe hanya"),
                    };
                    let d = Diag::error(
                        span,
                        format!("{en} only possible at the top level of a file"),
                        format!("{id} bisa ditulis di tingkat atas berkas"),
                    );
                    self.diag(match &s.kind {
                        StmtKind::Class(_) => d.help(
                            "this one uses variables of the function, or its name exists already: move it out and pass the values to `__init__`",
                            "kelas ini memakai variabel fungsi, atau namanya sudah ada: pindahkan ke luar dan berikan nilainya ke `__init__`",
                        ),
                        _ => d,
                    });
                }
                vec![]
            }
        }
    }

    /// `class C:` stood in a function here: the values in its body are computed now.
    pub(super) fn class_body(&mut self, args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let module = self.cxr().env.module;
        let Some(CallArg { value: Av::E(Expr { kind: ExprKind::Name(n), .. }), .. }) = args.first() else { return TExpr::error(span) };
        let mut classes = self.loaded.mods[module.0 as usize].ast.body.iter().filter_map(|s| if let StmtKind::Class(c) = &s.kind { Some(c) } else { None });
        let Some(c) = classes.find(|c| c.name.name == *n) else { return super::calls::nothing(span) };
        let values = self.in_module(module, vec![], |s| s.class_consts(c, span));
        block(values, super::calls::nothing(span))
    }

    /// `const` members of a class get their values where the class is defined.
    fn class_consts(&mut self, c: &'a ast::ClassDef, span: Span) -> TBlock {
        let module = self.cxr().env.module;
        let Some(d) = self.d.scopes[module.0 as usize].get(&c.name.name).and_then(|e| e.ty) else { return vec![] };
        let mut out = vec![];
        for (name, g) in self.d.ty(d).consts.clone() {
            let Some(value) = self.d.globals[g.ix()].value else { continue };
            let place = TExpr::new(TK::Global(g), self.globals[g.ix()].ty, value.span);
            let x = self.typed_value(value, place.ty, None);
            let literal = self.globals[g.ix()].literal.is_some();
            let assign = self.store(Dest::Place { place, name: name.to_string(), init: None }, x, span);
            if !literal {
                out.extend(assign);
            }
        }
        out.extend(self.announce(c, d));
        out
    }

    /// Python calls `__init_subclass__` of the base for every class that inherits from it.
    fn announce(&mut self, c: &'a ast::ClassDef, d: DeclId) -> Option<TStmt> {
        let span = c.name.span;
        let ty = self.t.mk(TyK::Nom(d, vec![].into()));
        let base = if c.generics.is_empty() { self.base_type(ty) } else { None };
        let args: Vec<_> = c.options.iter().map(|a| CallArg { name: a.name.as_ref(), value: Av::E(&a.value) }).collect();
        let hook = base.and_then(|b| self.method_for(b, "__init_subclass__", &args)).filter(|(f, _)| self.d.func(*f).def.cls.is_some());
        let Some((f, owner)) = hook else {
            if let (Some(a), Some(_)) = (c.options.first().and_then(|a| a.name.as_ref()), self.d.ty(d).base_decl) {
                self.diag(
                    Diag::error(a.span, format!("no `__init_subclass__` takes the option `{}`", a.name), format!("tidak ada `__init_subclass__` yang menerima opsi `{}`", a.name)).help(
                        "options after the base class are the arguments of its method `__init_subclass__(cls, ...)`",
                        "opsi setelah kelas induk adalah argumen metode `__init_subclass__(cls, ...)` milik kelas itu",
                    ),
                );
            }
            return None;
        };
        self.cls = Some(ty);
        let call = self.call_fn(f, Some(owner), None, &[], args, None, span);
        Some(st(TS::Expr(call), span))
    }

    /// `def add(x, i=i)` in a function: the default is the value that `i` has now.
    fn local_defaults(&mut self, f: &'a ast::FuncDef, ty: Ty) -> TBlock {
        let TyK::Func(ps, _) = self.t.get(ty) else { return vec![] };
        let mut out = self.wrapped_text(f);
        for (p, ty) in f.params.iter().zip(ps.iter()) {
            let Some(d) = &p.default else { continue };
            if !scan::free_in_expr(d).iter().any(|n| matches!(self.resolve(n), Res::Var(_))) {
                continue;
            }
            let x = self.expr_to(d, *ty, &Why::Assign(p.name.name.to_string()));
            let v = self.declare(&default_name(f, p), *ty, p.name.span, VarKind::Block);
            self.flow().set_var(v);
            out.push(st(TS::Let(v, Some(x)), p.name.span));
        }
        out
    }

    /// `@wraps(f)` where `f` is a function as a value of any kind: a variable with the name of the function.
    fn wrapped_text(&mut self, f: &'a ast::FuncDef) -> TBlock {
        let Some(n) = crate::decls::wrapped_name(f) else { return vec![] };
        let span = f.name.span;
        let Res::Var(v) = self.resolve(n) else { return vec![] };
        if !self.is_json(self.var_ty(v)) {
            return vec![];
        }
        let of = self.read_var(v, span, false);
        let x = self.method_call_typed(of, "__fn_name", vec![], span);
        let v = self.declare(&wrapped_text(f), STR, span, VarKind::Block);
        self.flow().set_var(v);
        vec![st(TS::Let(v, Some(x)), span)]
    }

    pub(super) fn expr_stmt(&mut self, e: &'a Expr, span: Span) -> TBlock {
        // Descriptions in quotes and `...` do nothing.
        if matches!(e.kind, ExprKind::Str(_)) {
            return vec![];
        }
        if let ExprKind::Call { callee, .. } = &e.kind {
            if self.cxr().env.is_std && self.frame().ret.is_async && matches!(&callee.kind, ExprKind::Name(n) if &**n == "__pause") {
                self.after_call();
                return vec![st(TS::Pause, span)];
            }
        }
        // `f() if ready else None`
        if let ExprKind::Cond { cond, then, other } = &e.kind {
            let c = self.cond(cond);
            self.cx().flow = c.yes;
            let yes = self.branch_stmt(then);
            let after = std::mem::replace(self.flow(), c.no);
            let no = self.branch_stmt(other);
            let last = std::mem::take(self.flow());
            self.cx().flow = after.join(last);
            return vec![st(TS::If(c.expr, yes, no), span)];
        }
        // `(start(), beep())` and `[start(), beep()]` in a lambda: one after the other.
        if let ExprKind::Tuple(parts) | ExprKind::List(parts) = &e.kind {
            if !parts.is_empty() && parts.iter().all(|p| matches!(p.kind, ExprKind::Call { .. } | ExprKind::None | ExprKind::Cond { .. })) {
                return parts.iter().flat_map(|p| self.branch_stmt(p)).collect();
            }
        }
        // `[print(x) for x in xs]` is a loop.
        if let ExprKind::ListComp { elt, clauses } = &e.kind {
            self.comp_writes(&[elt], clauses);
            return self.clauses(clauses, &mut |s| s.expr_stmt(elt, elt.span));
        }
        let errors = self.cxr().diags.len();
        self.cx().alone = Some(e.span);
        let x = self.expr(e, None);
        self.cx().alone = None;
        if self.is_mistake(&x) {
            self.flow().dead = true;
            return vec![st(TS::Expr(x), span)];
        }
        let useless = matches!(
            e.kind,
            ExprKind::Compare(..) | ExprKind::Name(_) | ExprKind::Attr { .. } | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Binary(..)
        );
        // Reading an attribute may run code that raises an error, and so may an operator of a class.
        let useless = useless && !matches!((&e.kind, &x.kind), (ExprKind::Attr { .. } | ExprKind::Binary(..), TK::Call(..) | TK::CallMethod(..)));
        if useless && !self.cxr().env.is_std && self.cxr().diags.len() == errors && !matches!(x.kind, TK::Error) {
            let mut d = Diag::warning(e.span, "the value of this expression is not used", "nilai ekspresi ini tidak dipakai");
            let is_func = matches!(self.t.get(x.ty), TyK::Func(..));
            if let ExprKind::Compare(_, rest) = &e.kind {
                if matches!(rest[0].0, ast::CmpOp::Eq) {
                    d = d.help("use `=` to assign", "gunakan `=` untuk mengisi variabel");
                }
            } else if is_func {
                d = d.help("add `()` to call the function", "tambahkan `()` untuk memanggil fungsinya");
            }
            self.diag(d);
        }
        if self.coro_result(x.ty).is_some() || self.async_elem(x.ty).is_some() {
            self.never_awaited(x.ty, e.span);
        }
        if x.is_simple() || matches!(x.kind, TK::Error | TK::Lambda(_) | TK::Global(_)) {
            return vec![];
        }
        vec![st(TS::Expr(x), span)]
    }

    fn branch_stmt(&mut self, e: &'a Expr) -> TBlock {
        let nothing = matches!(e.kind, ExprKind::None | ExprKind::Int(_) | ExprKind::Bool(_) | ExprKind::Name(_));
        if nothing { vec![] } else { self.expr_stmt(e, e.span) }
    }

    // --------------------------------------------------------- assignments

    /// Creates the variable of a plain assignment in the function that owns the name.
    fn create_plain(&mut self, name: &Name, ty: Ty, span: Span) -> VarId {
        let v = self.new_var(name, ty, span, VarKind::Plain);
        self.frame().scopes[0].insert(name.clone(), Binding::Var(v));
        self.shadows_global(name, span);
        v
    }

    /// Remembers a local that hides a global of the module; reported when functions use the global.
    fn shadows_global(&mut self, name: &Name, span: Span) {
        let env = &self.cxr().env;
        if env.is_std {
            return;
        }
        let global = self.d.scopes[env.module.0 as usize].get(name).and_then(|e| e.var);
        if let Some(g) = global.filter(|g| self.d.globals[g.ix()].module == env.module) {
            self.shadows.push((g, span));
        }
    }

    fn in_generator(&self) -> bool {
        let lambda = self.cxr().env.frames.last().and_then(|f| f.lambda);
        lambda.is_some_and(|l| matches!(self.lambdas[l.ix()].src, super::LamSrc::Gen { .. }))
    }

    pub(super) fn dest_name(&mut self, name: &Name, span: Span) -> Dest {
        let own = |place: TExpr| Dest::Place { place, name: name.to_string(), init: None };
        match self.resolve(name) {
            Res::Var(v) => {
                let info = &self.cxr().vars[v.ix()];
                let (kind, at, ty) = (info.kind, info.span, info.ty);
                if &**name == "self" && kind == VarKind::Param && self.cxr().env.self_ty.is_some() {
                    self.err(span, "`self` cannot be assigned", "`self` (`diri`) tidak bisa diisi");
                    return Dest::Bad;
                }
                if kind == VarKind::Const {
                    self.const_error(name, span, at);
                    return Dest::Bad;
                }
                if self.t.get(ty) == TyK::NoneT {
                    return Dest::Rebind(name.clone(), span);
                }
                own(TExpr::new(TK::Var(v), ty, span))
            }
            Res::Later(at) => {
                // `any((last := x) > 2 for x in xs)`: nobody else has a `last`.
                let w = &self.cxr().writes;
                let private = self.in_generator() && w.names.get(name).is_some_and(|n| w.in_generators.get(name) == Some(n));
                if !private && !self.frame().plain.contains_key(name) {
                    self.diag(
                        Diag::error(
                            span,
                            format!("`{name}` belongs to the enclosing function, which has not given it a value yet"),
                            format!("`{name}` milik fungsi di luarnya, yang belum memberinya nilai"),
                        )
                        .note(at, "it gets its value here", "nilainya diisi di sini")
                        .help(
                            format!("assign it before the inner function, or write `var {name} = ...` for a new variable"),
                            format!("isi sebelum fungsi dalam, atau tulis `var {name} = ...` untuk variabel baru"),
                        ),
                    );
                    return Dest::Bad;
                }
                let ty = self.open(span, 0);
                let v = self.create_plain(name, ty, span);
                own(TExpr::new(TK::Var(v), ty, span))
            }
            Res::Fn(_) => {
                self.err(
                    span,
                    format!("`{name}` is a function; use another name for the variable"),
                    format!("`{name}` adalah fungsi; pakai nama lain untuk variabelnya"),
                );
                Dest::Bad
            }
            Res::Entry(e) => {
                let Some(g) = e.var else {
                    self.err(
                        span,
                        format!("`{name}` is not a variable"),
                        format!("`{name}` bukan variabel"),
                    );
                    return Dest::Bad;
                };
                self.dest_global(g, name, span)
            }
            Res::None => {
                self.unknown_name(name, span, false);
                Dest::Bad
            }
        }
    }

    fn const_error(&mut self, name: &str, span: Span, at: Span) {
        self.diag(
            Diag::error(
                span,
                format!("`{name}` is a constant and cannot be changed"),
                format!("`{name}` adalah konstanta dan tidak bisa diubah"),
            )
            .note(at, "defined here", "didefinisikan di sini")
            .help("declare it with `var` instead of `const`", "deklarasikan dengan `var` (`ubah`), bukan `const` (`tetap`)"),
        );
    }

    fn dest_global(&mut self, g: GlobId, name: &str, span: Span) -> Dest {
        let decl = &self.d.globals[g.ix()];
        if decl.is_const && decl.span != span {
            let at = decl.span;
            self.const_error(name, span, at);
            return Dest::Bad;
        }
        let place = TExpr::new(TK::Global(g), self.globals[g.ix()].ty, span);
        Dest::Place { place, name: name.to_string(), init: None }
    }

    /// Checks the target of an assignment.
    fn dest(&mut self, t: &'a Expr) -> Dest {
        let span = t.span;
        match &t.kind {
            ExprKind::Name(n) => self.dest_name(n, span),
            ExprKind::Attr { obj, name, optional } => self.dest_attr(obj, name, *optional, span),
            ExprKind::Index { obj, index } => {
                let o = self.value(obj, None);
                let o = self.needed(o, Use::Store);
                match self.kind(o.ty) {
                    TyK::Str => {
                        let i = self.expr(index, None);
                        let d = Diag::error(span, "a `str` cannot be changed", "`str` tidak bisa diubah").help(
                            "build a new string, for example with slices or `replace`",
                            "buat teks baru, misalnya dengan irisan atau `replace`",
                        );
                        let text = "'str' object does not support item assignment".into();
                        Dest::raise(self.mistake_with(vec![o, i], Raised::Type, text, d, span))
                    }
                    TyK::List(_) if self.slice_in(index).is_some() => {
                        let bounds = self.slice_in(index).unwrap_or_default();
                        Dest::SetSlice(o, bounds)
                    }
                    TyK::Tuple(_) => {
                        let i = self.expr(index, None);
                        let d = Diag::error(span, "a tuple cannot be changed", "tuple tidak bisa diubah");
                        let text = "'tuple' object does not support item assignment".into();
                        Dest::raise(self.mistake_with(vec![o, i], Raised::Type, text, d, span))
                    }
                    TyK::Nom(..) => {
                        if self.find_method(o.ty, "__setitem__", Some(2)).is_none() {
                            let shown = self.show(o.ty);
                            self.diag(
                                Diag::error(
                                    span,
                                    format!("`{shown}` does not support assignment to elements"),
                                    format!("elemen `{shown}` tidak bisa diisi"),
                                )
                                .help("define `__setitem__(self, key, value)`", "definisikan `__setitem__(self, key, value)`"),
                            );
                            return Dest::Bad;
                        }
                        self.changes_inside(&o);
                        let i = self.value(index, None);
                        self.takes_key(&o, i.ty);
                        Dest::SetItem(o, i)
                    }
                    _ => {
                        let place = self.index_place(o, index, &Why::Key, span);
                        if matches!(place.kind, TK::Error) {
                            return Dest::Bad;
                        }
                        Dest::Place { place, name: "element".into(), init: None }
                    }
                }
            }
            ExprKind::Slice { obj, lo, hi, step } => {
                let o = self.value(obj, None);
                let o = self.needed(o, Use::Store);
                if self.takes_slice(o.ty, "__setitem__", "__setslice__").is_some() {
                    let s = self.slice_object([lo, hi, step].map(|b| b.as_deref()), span);
                    return Dest::SetItem(o, s);
                }
                let bounds = self.slice_bounds([lo, hi, step].map(|b| b.as_deref()), span);
                match self.kind(o.ty) {
                    TyK::List(_) => return Dest::SetSlice(o, bounds),
                    TyK::Nom(..) if self.find_method(o.ty, "__setslice__", Some(4)).is_some() => return Dest::SetSlice(o, bounds),
                    TyK::Error => {}
                    _ => {
                        let shown = self.show(o.ty);
                        self.err(span, format!("a slice of `{shown}` cannot be changed"), format!("irisan `{shown}` tidak bisa diubah"));
                    }
                }
                Dest::Bad
            }
            _ => {
                self.expr(t, None);
                self.err(span, "this cannot be assigned to", "ini tidak bisa diisi");
                Dest::Bad
            }
        }
    }

    fn dest_attr(&mut self, obj: &'a Expr, name: &'a Ident, optional: bool, span: Span) -> Dest {
        if optional {
            self.expr(obj, None);
            self.err(
                span,
                "`?.` cannot be used on the left of an assignment",
                "`?.` tidak bisa dipakai di kiri tanda sama dengan",
            );
            return Dest::Bad;
        }
        // `object(self).x = 1`
        let (obj, thawed) = super::calls::without_object(obj).map_or((obj, false), |o| (o, true));
        if let Some(en) = self.static_entry(obj) {
            if let Some(m) = en.module {
                return match self.d.scopes[m.0 as usize].get(&name.name).and_then(|e| e.var) {
                    Some(g) => self.dest_global(g, &name.name, span),
                    None => {
                        self.no_member(m, name);
                        Dest::Bad
                    }
                };
            }
            if let Some(d) = en.ty {
                let mut at = Some(d);
                while let Some(c) = at {
                    if let Some(g) = self.d.ty(c).consts.iter().find(|c| c.0 == name.name).map(|c| c.1) {
                        self.note_variable_store(c, g, &name.name, span);
                        return self.dest_global(g, &name.name, span);
                    }
                    at = self.d.ty(c).base_decl;
                }
                let type_name = self.d.ty(d).name.clone();
                self.diag(
                    Diag::error(
                        span,
                        format!("fields belong to objects, not to the type `{type_name}`"),
                        format!("atribut dimiliki objek, bukan tipe `{type_name}`"),
                    )
                    .help(
                        "use a global variable, or `const` in the class for a value that never changes",
                        "gunakan variabel global, atau `const` di kelas untuk nilai yang tidak berubah",
                    ),
                );
                return Dest::Bad;
            }
        }
        let on_self = matches!(&obj.kind, ExprKind::Name(n) if &**n == "self");
        let key = hook(SET, &name.name);
        if on_self && !thawed && self.cxr().init.is_some() {
            if let Some(d) = self.init_setter(name, &key, obj.span) {
                return d;
            }
        }
        if let (true, Some(class)) = (on_self, self.cxr().init.as_ref().map(|i| i.class)) {
            if let Some((i, ty)) = self.field(class, &name.name) {
                if let Some(place) = self.init_place(i, ty, span) {
                    return Dest::Place { place, name: name.name.to_string(), init: Some(i) };
                }
            }
        }
        if on_self && self.cxr().init.is_some() {
            if let Some(d) = self.init_setter(name, &setter_name(&name.name), obj.span) {
                return d;
            }
        }
        let o = self.value(obj, None);
        let o = self.needed_object(o, Use::SetAttr(name.name.clone()));
        let may_be_class = matches!(self.kind(o.ty), TyK::Func(..)) || self.is_json(o.ty) && self.things_to_set(&o, &name.name).is_none();
        let object = may_be_class && self.is_json(o.ty) && self.is_made(obj);
        if may_be_class && (object || !self.any_class_values()) && self.make_held_field(name) {
            return Dest::Bad;
        }
        if may_be_class && !object && self.sets_class_value(&o, name, span) {
            let n = &name.name;
            self.diag(
                Diag::error(span, format!("the class that gets `{n}` here has no such attribute"), format!("kelas yang diberi `{n}` di sini tidak punya atribut itu"))
                    .help(format!("give it one in its body: `{n} = None`"), format!("beri di badan kelasnya: `{n} = kosong`")),
            );
            return Dest::Bad;
        }
        self.dest_of(o, name, thawed, span)
    }

    /// The attribute `name` of the object `o`.
    pub(super) fn dest_of(&mut self, o: TExpr, name: &Ident, thawed: bool, span: Span) -> Dest {
        if matches!(o.kind, TK::Error) {
            return Dest::Bad;
        }
        if let Some(all) = self.things_to_set(&o, &name.name) {
            return match all[..] {
                [t] => {
                    let o = self.thing_as(o, t, Unfit::Attr(&name.name)).unwrap_or_else(|| TExpr::error(span));
                    self.dest_of(o, name, thawed, span)
                }
                _ => Dest::Things(o, all, name.clone()),
            };
        }
        let key = hook(SET, &name.name);
        if !thawed && self.find_method(o.ty, &key, Some(1)).is_some() {
            let ty = self.setter_type(o.ty, &key);
            return Dest::Setter(o, Setter { key: Ident { name: key.into(), span: name.span }, ty, init: None });
        }
        let of_struct = matches!(self.kind(o.ty), TyK::Nom(d, _) if self.d.ty(d).kind == TypeKind::Struct);
        if of_struct && !self.is_place(&o) {
            self.diag(
                Diag::error(
                    span,
                    "this changes only a temporary copy of the struct",
                    "ini hanya mengubah salinan sementara dari struct",
                )
                .help("store the struct in a variable first", "simpan dulu struct-nya di sebuah variabel"),
            );
            return Dest::Bad;
        }
        if let Some((f, owner)) = self.getter(o.ty, &name.name) {
            let key = Ident { name: setter_name(&name.name).into(), span: name.span };
            if self.find_method(o.ty, &key.name, Some(1)).is_some() {
                let ty = self.setter_type(o.ty, &key.name);
                return Dest::Setter(o, Setter { key, ty, init: None });
            }
            let at = self.d.func(f).def.name.span;
            let shown = self.show(owner);
            let d = Diag::error(
                span,
                format!("the property `{}` of `{shown}` cannot be assigned: it has no setter", name.name),
                format!("properti `{}` milik `{shown}` tidak bisa diisi: tidak punya setter", name.name),
            )
            .note(at, "the property", "propertinya")
            .help(
                format!("add `@{0}.setter` and `def {0}(self, value):` to the class", name.name),
                format!("tambahkan `@{0}.setter` dan `def {0}(self, value):` di kelasnya", name.name),
            );
            let text = format!("property '{}' of '{}' object has no setter", name.name, self.python_name(o.ty));
            return Dest::raise(self.mistake(Raised::Attribute, true, text, d, span));
        }
        if let TyK::Nom(d, _) = self.kind(o.ty) {
            if self.d.ty(d).frozen && !thawed && self.field(o.ty, &name.name).is_some() {
                let shown = self.show(o.ty);
                let d = Diag::error(
                    span,
                    format!("`{shown}` is frozen: its fields cannot be changed"),
                    format!("`{shown}` bersifat beku (`frozen`): atributnya tidak bisa diubah"),
                )
                .help("create a new object with the new value", "buat objek baru dengan nilai yang baru");
                let (error, text) = match self.is_named_tuple(o.ty) {
                    true => (Raised::Attribute, "can't set attribute".into()),
                    false => (Raised::Frozen, format!("cannot assign to field '{}'", name.name)),
                };
                return Dest::raise(self.mistake(error, true, text, d, span));
            }
        }
        if let Some((i, ty)) = self.field(o.ty, &name.name) {
            let known = self.t.open_var(ty).is_none() || self.infer_fields(o.ty, span) && self.field(o.ty, &name.name).is_some_and(|f| self.t.open_var(f.1).is_none());
            if !known {
                // This assignment tells the type.
                let place = TExpr::new(TK::Field(o.boxed(), i), ty, span);
                return Dest::Place { place, name: name.name.to_string(), init: None };
            }
        }
        let _ = self.kind(o.ty);
        let known = |d: DeclId| self.d.has_member(d, &name.name) || self.d.ty(d).consts.iter().any(|c| c.0 == name.name);
        let missing = matches!(self.t.get(o.ty), TyK::Nom(d, _) if !known(d));
        if missing && self.field(o.ty, crate::open_attrs::MORE).is_some() {
            // The attributes of such an object are in a dict.
            let more = self.field_of(o, &Ident { name: crate::open_attrs::MORE.into(), span: name.span }, span, None);
            let TyK::Dict(_, v) = self.t.get(more.ty) else { return Dest::Bad };
            let place = TExpr::new(TK::DictIndex(more.boxed(), str_lit(&name.name, name.span).boxed()), v, span);
            return Dest::Place { place, name: name.name.to_string(), init: None };
        }
        if missing && self.find_method(o.ty, &hook(GET, &name.name), Some(0)).is_some() {
            let shown = self.show(o.ty);
            self.diag(
                Diag::error(
                    span,
                    format!("`{shown}` has no field `{}` that could be assigned: `__getattr__` only reads", name.name),
                    format!("`{shown}` tidak punya atribut `{}` yang bisa diisi: `__getattr__` hanya membaca", name.name),
                )
                .help("write `__setattr__(self, name, value)` in the class too", "tulis juga `__setattr__(self, name, value)` di kelasnya"),
            );
            return Dest::Bad;
        }
        if self.make_field(o.ty, name) {
            return Dest::Bad;
        }
        let place = self.field_of(o, name, span, None);
        match &place.kind {
            TK::Field(..) => Dest::Place { place, name: name.name.to_string(), init: None },
            TK::Error => Dest::Bad,
            TK::Global(_) | TK::Int(_) | TK::Float(_) | TK::Str(_) | TK::Bool(_) => {
                self.const_error(&name.name, span, name.span);
                Dest::Bad
            }
            _ => {
                self.err(
                    span,
                    format!("`{}` is not a field and cannot be assigned", name.name),
                    format!("`{}` bukan atribut dan tidak bisa diisi", name.name),
                );
                Dest::Bad
            }
        }
    }

    /// Annotated type of the parameter of a setter.
    fn setter_type(&mut self, ty: Ty, key: &str) -> Option<Ty> {
        let (f, owner) = self.find_method(ty, key, Some(1))?;
        let decl = self.d.func(f);
        let (te, module) = (decl.def.params.get(1)?.ty.as_ref()?, decl.module);
        let env = self.owner_generics(f, owner);
        Some(self.lower_type_in(te, module, &env))
    }

    /// `self.size = n` in `__init__`: what the setter assigns has a value afterwards.
    fn init_setter(&mut self, name: &Ident, key: &str, at: Span) -> Option<Dest> {
        let i = self.cxr().init.as_ref()?;
        let (class, of_struct) = (i.class, i.struct_fields.is_some());
        let key = Ident { name: key.into(), span: name.span };
        let (f, _) = self.find_method(class, &key.name, Some(1))?;
        let names = scan::sure_fields(&self.d.func(f).def.body).unwrap_or_default();
        let fields: Vec<u32> = names.iter().filter_map(|n| self.field(class, n)).map(|f| f.0).collect();
        let ty = self.setter_type(class, &key.name);
        let o = if of_struct {
            self.struct_self(at)?
        } else {
            let old = self.cxr().flow.fields.clone();
            self.flow().fields.extend(&fields);
            self.self_escapes(at);
            self.flow().fields = old;
            let Res::Var(v) = self.resolve("self") else { return None };
            TExpr::new(TK::Var(v), class, at)
        };
        Some(Dest::Setter(o, Setter { key, ty, init: Some(fields) }))
    }

    /// Storage that can be changed in place (constants are found by lowering).
    pub fn is_place(&self, e: &TExpr) -> bool {
        match &e.kind {
            TK::Var(_) | TK::Global(_) | TK::Index(..) | TK::DictIndex(..) => true,
            TK::Field(o, _) => self.is_class(o.ty) || self.is_place(o),
            TK::Unwrap(a, _) => self.is_place(a),
            _ => behind_test(e).is_some(),
        }
    }

    /// Type an assigned value should have, as far as it is known.
    pub(super) fn dest_type(&self, d: &Dest) -> Option<Ty> {
        match d {
            Dest::Place { place, .. } if self.t.open_var(place.ty).is_none() => Some(place.ty),
            Dest::Setter(_, s) => s.ty,
            Dest::SetSlice(o, _) => Some(o.ty),
            _ => None,
        }
    }

    fn typed_value(&mut self, e: &'a Expr, ty: Ty, te: Option<&ast::TypeExpr>) -> TExpr {
        let want = self.t.open_var(ty).is_none().then_some(ty);
        self.value_for(e, want, te)
    }

    /// The value of a variable with the annotation `te`.
    fn value_for(&mut self, e: &'a Expr, want: Option<Ty>, te: Option<&ast::TypeExpr>) -> TExpr {
        let x = self.value(e, want);
        self.keeps_default(x.ty, want.unwrap_or(ERROR), te);
        x
    }

    /// Stores a checked value.
    pub(super) fn store(&mut self, d: Dest, value: TExpr, span: Span) -> TBlock {
        let value = self.require_value(value);
        let mistake = self.is_mistake(&value);
        if self.t.get(value.ty) == TyK::Never || mistake {
            if let Dest::Place { place, .. } = &d {
                let at = match place.kind {
                    TK::Var(v) => Some(self.cxr().vars[v.ix()].span),
                    TK::Global(g) => Some(self.d.globals[g.ix()].span),
                    _ => None,
                };
                self.valueless.extend(at);
            }
            self.flow().dead |= mistake;
            return vec![st(TS::Expr(value), span)];
        }
        match d {
            Dest::Bad => vec![],
            Dest::Raise(x) => {
                self.flow().dead = true;
                vec![st(TS::Expr(value), span), st(TS::Expr(x), span)]
            }
            Dest::Rebind(name, at) => {
                let value = self.none_is_optional(value);
                let v = self.new_var(&name, value.ty, at, VarKind::Plain);
                let from = self.resolve(&name);
                for f in self.cx().env.frames.iter_mut().rev() {
                    for s in f.scopes.iter_mut().rev() {
                        if let (Some(Binding::Var(old)), Res::Var(now)) = (s.get(&name), &from) {
                            if old == now {
                                s.insert(name.clone(), Binding::Var(v));
                                self.flow().set_var(v);
                                let place = TExpr::new(TK::Var(v), value.ty, at);
                                return vec![st(TS::Assign(place, value), span)];
                            }
                        }
                    }
                }
                vec![]
            }
            Dest::SetItem(o, i) => {
                let mut out = vec![];
                let at = TExpr::new(TK::Index(o.boxed(), i.boxed(), false), value.ty, span);
                let (at, value) = self.value_first(at, value, &mut out);
                let TK::Index(o, i, _) = at.kind else { return out };
                let x = self.method_call_typed(*o, "__setitem__", vec![*i, value], span);
                if !matches!(x.kind, TK::Error) {
                    out.push(st(TS::Expr(x), span));
                }
                out
            }
            Dest::SetSlice(o, mut args) => {
                let mut out = vec![];
                let mut value = value;
                if matches!(self.kind(o.ty), TyK::List(_)) {
                    if !matches!(self.kind(value.ty), TyK::List(_)) {
                        value = self.prelude_call("list", vec![value], span);
                    }
                    value = self.collected(value, o.ty);
                    value = self.coerce(value, o.ty, &Why::Value);
                }
                let value = self.hold(value, &mut out);
                args.push(value);
                let x = self.method_call_typed(o, "__setslice__", args, span);
                if !matches!(x.kind, TK::Error) {
                    out.push(st(TS::Expr(x), span));
                }
                out
            }
            Dest::Things(o, all, name) => {
                let mut out = vec![];
                let value = self.hold(value, &mut out);
                let (first, o) = self.hoist(o, "o");
                out.extend(first);
                let mut rest = vec![];
                for (i, t) in all.iter().rev().enumerate() {
                    let test = self.thing_is(o.clone(), *t);
                    let Some(x) = self.thing_as(o.clone(), *t, Unfit::Attr(&name.name)) else { continue };
                    let d = self.dest_of(x, &name, false, span);
                    let ss = self.store(d, value.clone(), span);
                    // The last one complains if it is something else.
                    rest = if i == 0 { ss } else { vec![st(TS::If(test, ss, rest), span)] };
                }
                out.extend(rest);
                out
            }
            Dest::Setter(o, s) => {
                let mut out = vec![];
                let value = self.hold(value, &mut out);
                let args = vec![CallArg { name: None, value: Av::T(value) }];
                let of_struct = s.init.is_some() && !self.is_class(o.ty);
                let x = match of_struct {
                    true => self.struct_init_call(o, &s.key, args, None, span),
                    false => self.method_call(o, &s.key.name, s.key.span, args, None, span),
                };
                self.flow().fields.extend(s.init.into_iter().flatten());
                if !matches!(x.kind, TK::Error) {
                    out.push(st(TS::Expr(x), span));
                }
                out
            }
            Dest::Place { place, name, init } => {
                let from = self.t.shallow(value.ty);
                self.late_store(&place, from);
                let hope = self.hope(&value);
                let (place, value) = self.first_value(place, value);
                let value = if self.t.open_var(place.ty).is_some() { self.none_is_optional(value) } else { value };
                let why = match &place.kind {
                    TK::Field(..) => Why::Field(name),
                    TK::Index(..) | TK::DictIndex(..) => Why::Element,
                    _ if init.is_some() => Why::Field(name),
                    _ => Why::Assign(name),
                };
                if let TK::Field(o, i) = &place.kind {
                    self.field_keeps_default(value.ty, o.ty, *i);
                }
                self.store_number(&place, value.ty);
                let x = self.coerce(value, place.ty, &why);
                match &place.kind {
                    TK::Var(v) => self.flow().set_var(*v),
                    TK::Global(g) => {
                        self.share_literals(place.ty);
                        let g = *g;
                        if !self.cxr().flow.globs.contains(&g) {
                            self.flow().globs.push(g);
                        }
                    }
                    TK::Field(..) => self.share_literals(place.ty),
                    _ => {}
                }
                if let Some(i) = init {
                    self.share_literals(place.ty);
                    self.flow().fields.push(i);
                }
                self.renarrow(&place, from);
                self.pass_hope(&place, hope);
                if matches!(x.kind, TK::Error) {
                    return vec![];
                }
                self.assignment(place, x, span)
            }
        }
    }

    /// `before = account.balance` was an `int` in the last round, and meanwhile the field has become a
    /// `float`: what the last round found out about the variable does not count any more.
    fn first_value(&mut self, place: TExpr, value: TExpr) -> (TExpr, TExpr) {
        if let TK::Global(g) = place.kind {
            return self.first_global(g, place, value);
        }
        let TK::Var(v) = place.kind else { return (place, value) };
        let var = &self.cxr().vars[v.ix()];
        let site = (self.trace(), var.span, 0);
        let first = var.kind == VarKind::Plain && var.span == place.span && !self.cxr().flow.has_var(v);
        if !first || !self.hints.contains_key(&site) || self.t.open_var(value.ty).is_some() {
            return (place, value);
        }
        // A value of any kind would fit, but it is no `str` any more.
        let fits = if self.became_any(value.ty, place.ty) { Err(value) } else { self.try_coerce(value, place.ty) };
        match fits {
            Ok(x) => (place, x),
            Err(x) if self.hope(&x).is_some() => (place, x),
            Err(x) => {
                self.hints.remove(&site);
                self.widened.remove(&site);
                let ty = self.open_at(site);
                self.cx().vars[v.ix()].ty = ty;
                (TExpr { ty, ..place }, x)
            }
        }
    }

    /// The same for a variable at the top level, which functions may have read already: everything starts again.
    fn first_global(&mut self, g: GlobId, place: TExpr, value: TExpr) -> (TExpr, TExpr) {
        let at = self.d.globals[g.ix()].span;
        let site = (0, at, 0);
        let first = at == place.span && self.d.globals[g.ix()].ty.is_none() && !self.cxr().flow.globs.contains(&g);
        if !first || self.pass > super::widen::MAX_PASSES || !self.hints.contains_key(&site) || !self.became_any(value.ty, place.ty) {
            return (place, value);
        }
        self.hints.remove(&site);
        self.widened.remove(&site);
        self.start_again = true;
        let ty = self.open_at(site);
        self.globals[g.ix()].ty = ty;
        (TExpr { ty, ..place }, value)
    }

    /// `words = set(words)` directly in the body of a function whose parameter `words` has no type: from here on
    /// the name may stand for a new variable. Not in branches and loops, where the old one may be met again, nor
    /// behind a local function that may use it.
    fn own_param(&self, d: &Dest) -> Option<Name> {
        let Dest::Place { place: TExpr { kind: TK::Var(v), .. }, .. } = d else { return None };
        let c = self.cxr();
        let info = c.vars.get(v.ix())?;
        let direct = c.env.frames.len() == 1 && c.env.frames[0].scopes.len() == 2 && self.lambdas.len() == c.first_lam;
        (direct && info.kind == VarKind::Param && self.is_untyped_param(info.span)).then(|| info.name.clone())
    }

    /// The value fits no variable of the type `old`. A number changes the type of the parameter from the start.
    fn is_new_type(&mut self, value: &TExpr, old: Ty) -> bool {
        let number = |t: Ty| matches!(self.t.get(t), TyK::Int(_) | TyK::Float(_));
        let is_value = !matches!(self.t.get(value.ty), TyK::NoneT | TyK::Unit | TyK::Never | TyK::Error | TyK::Var(_));
        if !is_value || number(value.ty) && number(old) || self.hope(value).is_some() {
            return false;
        }
        let before = self.moment();
        let fits = self.try_coerce(value.clone(), old).is_ok();
        self.go_back(&before);
        !fits
    }

    /// The assigned value is evaluated before the object it is given to.
    pub(super) fn hold(&mut self, value: TExpr, out: &mut TBlock) -> TExpr {
        if is_pure(&value) || matches!(value.kind, TK::Lambda(_) | TK::Error) {
            return value;
        }
        let (s, r) = self.temp("v", value);
        out.push(s);
        r
    }

    /// After an assignment: what was known about the place is void, but the type of the new value
    /// tells whether it is none.
    pub(super) fn renarrow(&mut self, place: &TExpr, from: Ty) {
        if matches!(place.kind, TK::Index(..) | TK::DictIndex(..)) {
            // Another index may mean the same element.
            self.forget_items(None);
            if !matches!(self.t.get(place.ty), TyK::Optional(_)) {
                return;
            }
        }
        let Some(p) = self.path_of(place) else { return };
        if let Some(last) = p.fields.last() {
            // The same field may be reachable under another name.
            self.doubt_unless(|_, n| !n.fields.contains(last));
        }
        // `n = n.left` before the type of `left` is known: `start_loop` still hopes.
        let hope = self.t.loose && self.t.has_error(from) && self.cxr().flow.narrow.iter().any(|n| n.0 == p);
        if hope {
            return;
        }
        self.forget(&p);
        if let TyK::Optional(t) = self.t.get(place.ty) {
            let unknown = matches!(self.t.get(from), TyK::Optional(_) | TyK::NoneT | TyK::Weak(_) | TyK::Error | TyK::Var(_));
            // null in a `Json` becomes none.
            let unknown = unknown || self.is_json(from) && !self.is_json(t);
            if !unknown || self.t.open_lit(from) {
                self.set_narrow(p, t);
            }
        }
    }

    /// Classes of which the first is no subclass of the second. `with open(a) as f` after `with open(b, "rb") as f`
    /// makes another variable then.
    fn unrelated(&mut self, new: Ty, have: Ty) -> bool {
        let (new, have) = (self.concrete(new), self.concrete(have));
        matches!((self.t.get(new), self.t.get(have)), (TyK::Nom(a, _), TyK::Nom(b, _)) if a != b) && !self.is_subtype(new, have)
    }

    /// Notes an assignment to a variable that is an error, or that gives the variable a base class of its value: the
    /// variable may have been meant to change its type.
    fn note_rebind(&mut self, t: &Expr, before: usize, joined: u32) {
        if let ExprKind::Name(n) = &t.kind {
            if self.mistakes() > before || self.joined > joined {
                self.rebinds.push((self.cxr().env.module, n.clone(), t.span));
            }
        }
    }

    fn assign_stmt(&mut self, targets: &'a [Expr], value: &'a Expr, span: Span) -> TBlock {
        let (before, joined, stuck) = (self.mistakes(), self.joined, self.tables.stuck);
        let out = self.assignments(targets, value, span);
        if let [t] = targets {
            self.note_rebind(t, before, joined);
            self.note_any_param(t, stuck);
            if self.mistakes() > before {
                self.note_float_list(t, value);
            }
        }
        out
    }

    /// `xs = [x / 2 for x in xs]` in a loop, where the caller has given a list of ints: the variable needs one of floats.
    fn note_float_list(&mut self, t: &'a Expr, value: &'a Expr) {
        if self.strict || self.cxr().env.is_std || !matches!(t.kind, ExprKind::Name(_) | ExprKind::Index { .. }) {
            return;
        }
        let at = self.moment();
        let d = self.dest(t);
        let own = self.dest_type(&d);
        let new = self.value(value, None).ty;
        let new = self.concrete(new);
        let floats = own.is_some_and(|own| self.floats_for_ints(own, new));
        self.go_back(&at);
        match &t.kind {
            _ if !floats => {}
            ExprKind::Name(n) => self.float_lists.push((self.cxr().env.module, n.clone(), t.span)),
            // `rows[i] = [x / 2 for x in rows[i]]`: the caller has made the list.
            _ => self.ask_caller(FLOAT, INT),
        }
    }

    /// `new` is `old` with floats in the place of ints, inside lists or dicts.
    fn floats_for_ints(&mut self, old: Ty, new: Ty) -> bool {
        match (self.t.get(old), self.t.get(new)) {
            (TyK::List(a), TyK::List(b)) => matches!((self.t.get(a), self.t.get(b)), (TyK::Int(_), TyK::Float(_))) || self.floats_for_ints(a, b),
            (TyK::Dict(k, a), TyK::Dict(l, b)) => {
                self.t.zonk(k) == self.t.zonk(l) && (matches!((self.t.get(a), self.t.get(b)), (TyK::Int(_), TyK::Float(_))) || self.floats_for_ints(a, b))
            }
            _ => false,
        }
    }

    fn assignments(&mut self, targets: &'a [Expr], value: &'a Expr, span: Span) -> TBlock {
        let mut out = vec![];
        if let [t] = targets {
            if is_ignored(t) {
                let x = self.value(value, None);
                return self.assign_part(t, x, span);
            }
            if !matches!(t.kind, ExprKind::Tuple(_) | ExprKind::List(_)) {
                let d = self.dest(t);
                let want = self.dest_type(&d);
                self.note_fixed(t, value);
                let own = self.own_param(&d);
                let x = if own.is_some() { self.value_or_other(value, want) } else { self.value(value, want) };
                self.note_view(t, value, &x);
                if let (Some(have), ExprKind::Name(n)) = (want, &t.kind) {
                    if self.t.open_var(x.ty).is_some() && self.t.open_var(have).is_none() {
                        self.open_rebinds.push((self.cxr().env.module, n.clone(), t.span));
                    }
                }
                if let Some(name) = own.filter(|_| want.is_some_and(|w| self.is_new_type(&x, w))) {
                    return self.store(Dest::Rebind(name, t.span), x, span);
                }
                if let (Some(have), ExprKind::Name(n), true) = (want, &t.kind, is_with(value)) {
                    if self.unrelated(x.ty, have) {
                        return self.declare_with(n, t.span, None, Some(x), VarKind::Block, span);
                    }
                }
                return self.store(d, x, span);
            }
            let x = self.value(value, None);
            let x = self.fix_parts(x, &mut out);
            self.unpack(t, x, &mut out, &mut |s, t, x, out| out.extend(s.assign_part(t, x, span)));
            return out;
        }
        let before = self.moment();
        let mut x = self.value(value, None);
        if let Some(json) = self.any_of_chain(targets, &x) {
            self.go_back(&before);
            x = self.value(value, Some(json));
            x = self.coerce(x, json, &Why::Value);
            let (s, r) = self.temp("v", x);
            out.push(s);
            for t in targets {
                out.extend(self.assign_part(t, r.clone(), span));
            }
            if !self.failed_since(&before) {
                return out;
            }
            out.clear();
            self.go_back(&before);
            x = self.value(value, None);
        }
        let x = self.none_is_optional(x);
        let x = self.any_function_part(x);
        let x = if x.is_literal() {
            x
        } else {
            let (s, r) = self.temp("v", x);
            out.push(s);
            r
        };
        for t in targets {
            self.unpack(t, x.clone(), &mut out, &mut |s, t, x, out| out.extend(s.assign_part(t, x, span)));
        }
        out
    }

    /// `d["k"] = d["l"] = [3]` for a `d` with values of any kind: both have the same list, so it has to be one of such values.
    fn any_of_chain(&mut self, targets: &'a [Expr], x: &TExpr) -> Option<Ty> {
        if self.strict || self.cxr().env.is_std || !matches!(self.kind(x.ty), TyK::List(_) | TyK::Dict(..) | TyK::Set(_)) {
            return None;
        }
        let before = self.moment();
        let places = targets.iter().filter(|t| matches!(t.kind, ExprKind::Index { .. } | ExprKind::Attr { .. }));
        let any = places.into_iter().any(|t| {
            let d = self.dest(t);
            self.dest_type(&d).is_some_and(|t| self.is_json(t))
        });
        self.go_back(&before);
        if any { self.json_type() } else { None }
    }

    fn assign_part(&mut self, t: &'a Expr, x: TExpr, span: Span) -> TBlock {
        let (before, joined) = (self.mistakes(), self.joined);
        let out = self.assign_one(t, x, span);
        self.note_rebind(t, before, joined);
        out
    }

    fn assign_one(&mut self, t: &'a Expr, x: TExpr, span: Span) -> TBlock {
        let d = self.dest(t);
        if let (true, Some(have)) = (is_ignored(t), self.dest_type(&d)) {
            // `_, a = f()`: every `_` may have another type.
            let (have, new) = (self.concrete(have), self.concrete(x.ty));
            if !matches!(self.t.get(have), TyK::Var(_)) && self.t.zonk(have) != self.t.zonk(new) {
                return self.declare_with(&"_".into(), t.span, None, Some(x), VarKind::Block, span);
            }
        }
        self.store(d, x, span)
    }

    /// Evaluates all parts of a tuple on the right side before anything on the left changes.
    fn fix_parts(&mut self, x: TExpr, out: &mut TBlock) -> TExpr {
        let TK::TupleLit(parts) = x.kind else { return x };
        let parts = parts
            .into_iter()
            .map(|p| {
                if p.is_literal() || matches!(p.kind, TK::Error) {
                    return p;
                }
                if matches!(p.kind, TK::TupleLit(_)) {
                    return self.fix_parts(p, out);
                }
                let p = self.any_function_part(p);
                let (s, r) = self.temp("v", p);
                out.push(s);
                r
            })
            .collect();
        TExpr { kind: TK::TupleLit(parts), ..x }
    }

    fn decl_stmt(&mut self, kind: DeclKind, target: &'a Expr, ty: Option<&'a ast::TypeExpr>, value: Option<&'a Expr>, span: Span) -> TBlock {
        let top = self.at_module_top();
        let ExprKind::Name(name) = &target.kind else {
            if kind == DeclKind::Bare {
                // `self.items: list[int] = []`; the type is read with the class.
                let d = self.dest(target);
                if let (Some(te), Some(have)) = (ty, self.dest_type(&d)) {
                    let t = self.lower_type(te);
                    self.same_type(have, t, te.span);
                }
                let Some(value) = value else { return vec![] };
                let want = self.dest_type(&d);
                let x = self.value_for(value, want, ty);
                return self.store(d, x, span);
            }
            let Some(value) = value else { return vec![] };
            let mut out = vec![];
            let x = self.value(value, None);
            let var_kind = if kind == DeclKind::Const { VarKind::Const } else { VarKind::Block };
            self.unpack(target, x, &mut out, &mut |s, t, x, out| {
                let ExprKind::Name(n) = &t.kind else {
                    s.err(t.span, "only names are possible here", "di sini hanya boleh nama");
                    return;
                };
                if top {
                    let d = s.dest_name(n, t.span);
                    out.extend(s.store(d, x, span));
                } else {
                    out.extend(s.declare_with(n, t.span, None, Some(x), var_kind, span));
                }
            });
            return out;
        };
        if kind == DeclKind::Bare {
            let declared = ty.map(|t| self.lower_type(t));
            if let Res::Later(_) = self.resolve(name) {
                if self.frame().plain.contains_key(name) {
                    let t = declared.unwrap_or_else(|| self.open(target.span, 0));
                    self.create_plain(name, t, target.span);
                }
            }
            let d = self.dest_name(name, target.span);
            // The type of a global that gets its first value inside of a block is still open here.
            let have = if let Dest::Place { place, .. } = &d { Some(place.ty) } else { self.dest_type(&d) };
            if let (Some(t), Some(have), Some(te)) = (declared, have, ty) {
                self.same_type(have, t, te.span);
            }
            let Some(value) = value else { return vec![] };
            let want = self.dest_type(&d);
            let x = self.value_for(value, want, ty);
            self.typed_store = ty.is_some();
            let out = self.store(d, x, span);
            self.typed_store = false;
            return out;
        }
        let global = match self.resolve(name) {
            Res::Entry(e) if top => e.var.filter(|g| self.d.globals[g.ix()].module == self.cxr().env.module),
            _ => None,
        };
        let var_kind = if kind == DeclKind::Const { VarKind::Const } else { VarKind::Block };
        if let Some(g) = global {
            if self.d.globals[g.ix()].span == target.span {
                let d = self.dest_global(g, name, target.span);
                let Some(value) = value else { return vec![] };
                let want = self.dest_type(&d);
                let x = self.value_for(value, want, ty);
                let literal = self.globals[g.ix()].literal.is_some();
                let ss = self.store(d, x, span);
                return if literal { vec![] } else { ss };
            }
            if self.d.globals[g.ix()].is_const {
                let at = self.d.globals[g.ix()].span;
                self.const_error(name, target.span, at);
                return vec![];
            }
            // `var` again at top level: the same variable if the type fits, else a new one that
            // the rest of the file sees.
            let have = self.globals[g.ix()].ty;
            let declared = ty.map(|t| self.lower_type(t));
            let x = value.map(|v| match declared {
                Some(t) => self.typed_value(v, t, ty),
                None => self.value(v, None),
            });
            let new = declared.or(x.as_ref().map(|x| x.ty)).unwrap_or(have);
            let (new, have) = (self.concrete(new), self.concrete(have));
            if kind != DeclKind::Const && self.t.zonk(new) == self.t.zonk(have) {
                let Some(x) = x else { return vec![] };
                let d = self.dest_global(g, name, target.span);
                return self.store(d, x, span);
            }
            return self.declare_with(name, target.span, declared, x, var_kind, span);
        }
        let declared = ty.map(|t| self.lower_type(t));
        let x = value.map(|v| match declared {
            Some(t) => self.typed_value(v, t, ty),
            None => self.value(v, None),
        });
        self.declare_with(name, target.span, declared, x, var_kind, span)
    }

    fn same_type(&mut self, have: Ty, new: Ty, span: Span) {
        if self.t.has_error(have) || self.t.has_error(new) || self.t.unify(have, new) {
            return;
        }
        let (a, b) = (self.show(have), self.show(new));
        self.diag(
            Diag::error(
                span,
                format!("this variable already has the type `{a}`, not `{b}`"),
                format!("variabel ini sudah bertipe `{a}`, bukan `{b}`"),
            )
            .help("use `var` to make a new variable", "gunakan `var` untuk membuat variabel baru"),
        );
    }

    /// `var name: declared = value` in the current block.
    fn declare_with(&mut self, name: &Name, at: Span, declared: Option<Ty>, value: Option<TExpr>, kind: VarKind, span: Span) -> TBlock {
        let Some(value) = value else {
            let ty = declared.unwrap_or_else(|| self.open(at, 0));
            let v = self.declare(name, ty, at, kind);
            return vec![st(TS::Let(v, None), span)];
        };
        let value = self.require_value(value);
        if self.t.get(value.ty) == TyK::Never {
            let ty = declared.unwrap_or_else(|| self.open(at, 0));
            let v = self.declare(name, ty, at, kind);
            self.valueless.insert(at);
            return vec![st(TS::Let(v, None), span), st(TS::Expr(value), span)];
        }
        let from = self.t.shallow(value.ty);
        let hope = self.hope(&value);
        let value = if declared.is_none() { self.none_is_optional(value) } else { value };
        let ty = declared.unwrap_or(value.ty);
        let x = self.coerce(value, ty, &Why::Assign(name.to_string()));
        let v = self.declare(name, ty, at, kind);
        self.flow().set_var(v);
        let place = TExpr::new(TK::Var(v), ty, at);
        self.renarrow(&place, from);
        self.pass_hope(&place, hope);
        if matches!(x.kind, TK::Error) {
            return vec![];
        }
        vec![st(TS::Let(v, Some(x)), span)]
    }

    /// The place with everything in it evaluated, so that it can be used twice.
    pub(super) fn fix_place(&mut self, place: TExpr, out: &mut TBlock) -> TExpr {
        let TExpr { kind, ty, span } = place;
        let mut hold = |s: &mut Self, x: TExpr, name: &str| {
            let (ss, r) = s.hoist(x, name);
            out.extend(ss);
            r
        };
        let kind = match kind {
            TK::Field(o, i) if self.is_class(o.ty) => TK::Field(hold(self, *o, "o").boxed(), i),
            TK::Index(xs, i, u) => {
                let xs = hold(self, *xs, "xs");
                TK::Index(xs.boxed(), hold(self, *i, "i").boxed(), u)
            }
            TK::DictIndex(d, k) => {
                let d = hold(self, *d, "d");
                TK::DictIndex(d.boxed(), hold(self, *k, "k").boxed())
            }
            TK::Field(o, i) => TK::Field(self.fix_owner(*o, out).boxed(), i),
            TK::Unwrap(o, c) => TK::Unwrap(self.fix_owner(*o, out).boxed(), c),
            k => k,
        };
        TExpr { kind, ty, span }
    }

    /// [`Self::fix_place`] for the struct that a field belongs to. `xs[-1].n += f()` changes the element that
    /// was the last one before the call, also when the call makes the list longer.
    fn fix_owner(&mut self, owner: TExpr, out: &mut TBlock) -> TExpr {
        let mut owner = self.fix_place(owner, out);
        let TK::Index(xs, i, _) = &mut owner.kind else { return owner };
        if i.ty != INT || matches!(i.kind, TK::Int(n) if n >= 0) {
            return owner;
        }
        let span = i.span;
        if i.is_literal() {
            let (s, r) = self.temp("i", (**i).clone());
            out.push(s);
            **i = r;
        }
        let len = builtin(Builtin::ListLen, vec![(**xs).clone()], INT, span);
        let sum = binary(BinOp::Add, (**i).clone(), len.clone());
        let inside = and(binary(BinOp::Lt, (**i).clone(), int_lit(0, span)), binary(BinOp::Ge, sum, int_lit(0, span)));
        out.push(st(TS::If(inside, vec![st(TS::OpAssign((**i).clone(), BinOp::Add, len), span)], vec![]), span));
        owner
    }

    /// `xs += ys` and `xs *= 2` change the list that `xs` holds, as in Python, and so do the operators of sets,
    /// `d |= e` and classes with `__iadd__`. Gives `y` back if there is no such method.
    fn change_in_place(&mut self, op: ast::BinOp, old: &TExpr, y: TExpr, span: Span) -> Result<TExpr, TExpr> {
        use ast::BinOp::*;
        let of = self.kind(old.ty);
        if matches!(of, TyK::Int(_) | TyK::Float(_) | TyK::Str | TyK::Bool) {
            // `small += 1`: the type of the literal is still open.
            return Err(y);
        }
        let more = matches!((&of, op), (TyK::List(_), Add)) && (matches!(self.kind(y.ty), TyK::Tuple(_)) || self.collects(y.ty, false));
        let method = match (of, op, self.kind(y.ty)) {
            (TyK::List(_), Add, k) if more || matches!(k, TyK::List(_)) => "extend",
            (TyK::List(_), Mul, TyK::Int(_)) => "__times",
            (TyK::Dict(..), BitOr, TyK::Dict(..) | TyK::List(_) | TyK::Nom(..)) | (TyK::Set(_), BitOr, TyK::Set(_)) => "update",
            (TyK::Set(_), BitAnd, TyK::Set(_)) => "intersection_update",
            (TyK::Set(_), Sub, TyK::Set(_)) => "difference_update",
            (TyK::Set(_), BitXor, TyK::Set(_)) => "symmetric_difference_update",
            (TyK::Nom(..), ..) if self.is_json(old.ty) && !self.strict => return Ok(self.change_any(op, old, y, span)),
            (TyK::Nom(..), ..) => {
                let name = super::ops::op_name(op).1.replacen("__", "__i", 1);
                if self.find_method(old.ty, &name, Some(1)).is_none() {
                    return Err(y);
                }
                return Ok(self.method_call_typed(old.clone(), &name, vec![y], span));
            }
            _ => return Err(y),
        };
        let (method, y) = match y.kind {
            TK::ListLit(mut xs) if xs.len() == 1 && method == "extend" => ("append", xs.remove(0)),
            kind => (method, TExpr { kind, ..y }),
        };
        let x = self.method_call_typed(old.clone(), method, vec![y], span);
        if matches!(x.kind, TK::Error) {
            return Ok(x);
        }
        Ok(block(vec![st(TS::Expr(x), span)], old.clone()))
    }

    /// What `o.prop += x` and `o[k] += x` put into the place behind a method: the old value, changed if it can change.
    fn changed_value(&mut self, op: ast::BinOp, old: TExpr, value: &'a Expr, span: Span, out: &mut TBlock) -> TExpr {
        let (first, old) = self.hoist(old, "old");
        out.extend(first);
        let y = self.value(value, None);
        match self.change_in_place(op, &old, y, span) {
            Ok(x) => x,
            Err(y) => self.binary(op, old, y, span),
        }
    }

    fn aug_assign(&mut self, op: ast::BinOp, target: &'a Expr, value: &'a Expr, span: Span) -> TBlock {
        if let ExprKind::Name(n) = &target.kind {
            if let Res::Entry(e) = self.resolve(n) {
                let c = self.cxr();
                let top = c.env.frames.len() == 1 && matches!(self.insts[c.inst.ix()].kind, InstKind::Module(_));
                let declared = c.env.frames.last().is_some_and(|f| f.globals.contains(n));
                if let (Some(g), false, false) = (e.var, top, declared) {
                    let at = self.d.globals[g.ix()].span;
                    self.value(value, None);
                    self.diag(
                        Diag::error(
                            span,
                            format!("`{n}` is a global variable; this function must declare it to change it"),
                            format!("`{n}` adalah variabel global; fungsi ini harus mendeklarasikannya untuk mengubahnya"),
                        )
                        .note(at, "the global variable", "variabel globalnya")
                        .help(
                            format!("write `global {n}` at the start of the function"),
                            format!("tulis `global {n}` di awal fungsi"),
                        ),
                    );
                    return vec![];
                }
            }
            if let Res::Later(at) = self.resolve(n) {
                self.unassigned(n, target.span, Some(at), None, false);
                self.value(value, None);
                return vec![];
            }
        }
        let mut out = vec![];
        let d = self.dest(target);
        match d {
            Dest::Bad => {
                self.value(value, None);
                vec![]
            }
            Dest::Raise(x) => {
                let v = self.value(value, None);
                self.flow().dead = true;
                vec![st(TS::Expr(v), span), st(TS::Expr(x), span)]
            }
            Dest::SetSlice(o, bounds) => {
                let (s1, o) = self.hoist(o, "o");
                out.extend(s1);
                let mut at = vec![];
                for b in bounds {
                    let (s, b) = self.hoist(b, "b");
                    out.extend(s);
                    at.push(b);
                }
                let old = self.method_call_typed(o.clone(), "__slice__", at.clone(), span);
                let (s2, old) = self.hoist(old, "old");
                out.extend(s2);
                let y = self.value(value, None);
                let r = self.binary(op, old, y, span);
                out.extend(self.store(Dest::SetSlice(o, at), r, span));
                out
            }
            Dest::Rebind(n, at) => {
                self.err(at, format!("`{n}` is none here"), format!("`{n}` kosong di sini"));
                vec![]
            }
            Dest::SetItem(o, i) => {
                let (s1, o) = self.hoist(o, "o");
                let (s2, i) = self.hoist(i, "k");
                out.extend(s1.into_iter().chain(s2));
                let old = self.method_call_typed(o.clone(), "__getitem__", vec![i.clone()], span);
                let r = self.changed_value(op, old, value, span, &mut out);
                out.extend(self.store(Dest::SetItem(o, i), r, span));
                out
            }
            Dest::Things(o, all, name) => {
                let (first, o) = self.hoist(o, "o");
                out.extend(first);
                let old = self.field_of(o.clone(), &name, target.span, None);
                let r = self.changed_value(op, old, value, span, &mut out);
                out.extend(self.store(Dest::Things(o, all, name), r, span));
                out
            }
            Dest::Setter(o, s) => {
                let of_struct = !self.is_class(o.ty);
                let (first, o) = if of_struct { (vec![], o) } else { self.hoist(o, "o") };
                out.extend(first);
                let name = s.key.name.strip_prefix(SET).map_or(s.key.name.trim_end_matches('='), |n| &n[1..]);
                let name = Ident { name: name.into(), span: s.key.span };
                let old = self.field_of(o.clone(), &name, target.span, None);
                let r = self.changed_value(op, old, value, span, &mut out);
                out.extend(self.store(Dest::Setter(o, s), r, span));
                out
            }
            Dest::Place { place, name, init } => {
                // An undecided literal should see a float before it is fixed as an int.
                let early = (self.t.open_lit(place.ty)).then(|| self.value(value, None));
                if let Some(y) = &early {
                    let ty = y.ty;
                    if matches!(self.t.get(ty), TyK::Float(_)) {
                        self.store_number(&place, ty);
                        self.t.unify(place.ty, ty);
                    }
                }
                let read = match &place.kind {
                    TK::Var(v) => self.read_var(*v, target.span, false),
                    TK::Global(g) => self.read_global(*g, target.span, false),
                    _ => {
                        if let Some(i) = init {
                            if self.unassigned_fields().contains(&i) {
                                if let Some(c) = &mut self.cx().init {
                                    c.early.push((target.span, i));
                                }
                            }
                        }
                        let ty = self.concrete(place.ty);
                        let read = self.narrowed(TExpr { ty, ..place.clone() });
                        self.late_read(read)
                    }
                };
                let read = tested_first(read, &mut out);
                // Only what a test found out before some call allows the calculation, see `hopes.rs`.
                let hope = if matches!(self.t.get(read.ty), TyK::Optional(_)) { self.hope(&read) } else { None };
                let read = match hope {
                    Some(ty) => self.look_again(read, ty),
                    None => read,
                };
                let as_old = |s: &mut Self, now: TExpr, ty: Ty| match hope {
                    Some(_) => s.look_again(now, ty),
                    None => s.narrow_to(now, ty),
                };
                if matches!(read.kind, TK::Error) {
                    if early.is_none() {
                        self.value(value, None);
                    }
                    return vec![];
                }
                let y = match early {
                    Some(y) => y,
                    None => {
                        let container = matches!(self.kind(read.ty), TyK::List(_) | TyK::Set(_) | TyK::Dict(..));
                        let want = container.then_some(read.ty);
                        let source = match (op, self.kind(read.ty)) {
                            (ast::BinOp::Add, TyK::List(t)) => self.added_values(value, t, want),
                            (ast::BinOp::BitOr, TyK::Dict(k, v)) => {
                                let pair = self.t.tuple(vec![k, v]);
                                self.added_values(value, pair, want)
                            }
                            _ => None,
                        };
                        match source {
                            Some(x) => self.require_value(x),
                            None => self.value(value, want),
                        }
                    }
                };
                if let TK::Var(_) | TK::Global(_) = place.kind {
                    let root = self.path_of(&place).map(|p| p.root);
                    self.forget_items(root);
                }
                let ty = self.concrete(read.ty);
                // `xs += generator()`
                let y = if matches!((op, self.t.get(ty)), (ast::BinOp::Add, TyK::List(_))) && !self.is_lazy(y.ty) { self.collected(y, ty) } else { y };
                let plain = std::mem::discriminant(&read.kind) == std::mem::discriminant(&place.kind);
                // The old value in the calculation: the variable itself, or a stand-in that is
                // filled in only when the change cannot be made in place.
                let local = matches!((&place.kind, &read.kind), (TK::Var(_), TK::Var(_)));
                let old = if local { read } else { TExpr::new(TK::Var(self.new_var("old", ty, span, VarKind::Temp)), ty, target.span) };
                let TK::Var(old_var) = old.kind else { return vec![] };
                let is_old = |e: &TExpr| matches!(e.kind, TK::Var(v) if v == old_var);
                let calls = self.acts(&y) != super::order::Acts::No;
                let direct = plain && (local || !calls);
                let r = match self.change_in_place(op, &old, y, span) {
                    // The place holds the same object afterwards.
                    Ok(TExpr { kind: TK::Block(ss, v), .. }) if is_old(&v) && (local || !calls) => {
                        if !local {
                            let ty = self.concrete(place.ty);
                            let now = TExpr { ty, ..place };
                            let now = if plain { now } else { as_old(self, now, old.ty) };
                            out.push(st(TS::Let(old_var, Some(now)), span));
                        }
                        out.extend(ss);
                        return out;
                    }
                    Ok(x) => x,
                    Err(y) => self.binary(op, old, y, span),
                };
                let same = self.t.zonk(r.ty) == self.t.zonk(place.ty);
                let r = match r.kind {
                    TK::Concat(mut parts) if plain && same && parts.first().is_some_and(is_old) => {
                        // Appends to the text from before the parts were computed, as `place + parts` does.
                        parts.remove(0);
                        let place = if calls { self.fix_place(place, &mut out) } else { place };
                        out.push(st(TS::StrAppend(place, TExpr::new(TK::Concat(parts), STR, span)), span));
                        return out;
                    }
                    // `g **= 2` reads the old value twice.
                    TK::Binary(m, a, b)
                        if direct
                            && same
                            && is_old(&a)
                            && !m.is_comparison()
                            && (local || !crate::uses::mentions(&b, old_var, &HashMap::default())) =>
                    {
                        out.push(st(TS::OpAssign(place, m, *b), span));
                        return out;
                    }
                    kind => TExpr { kind, ..r },
                };
                if matches!(r.kind, TK::Error) {
                    return vec![];
                }
                let (seen, from) = (place.clone(), self.t.shallow(r.ty));
                let place = self.fix_place(place, &mut out);
                if !local {
                    let ty = self.concrete(place.ty);
                    let now = TExpr { ty, ..place.clone() };
                    let old_ty = self.var_ty(old_var);
                    let now = if plain { now } else { as_old(self, now, old_ty) };
                    out.push(st(TS::Let(old_var, Some(now)), span));
                }
                out.extend(self.store(Dest::Place { place, name, init }, r, span));
                self.renarrow(&seen, from); // the program names it differently than `place` does now
                out
            }
        }
    }

    fn global_stmt(&mut self, names: &'a [Ident]) -> TBlock {
        let c = self.cxr();
        if c.env.frames.len() == 1 && matches!(self.insts[c.inst.ix()].kind, InstKind::Module(_)) {
            return vec![];
        }
        for n in names {
            if let Some(Binding::Var(v)) = self.frame().scopes.iter().rev().find_map(|s| s.get(&n.name)).copied() {
                let at = self.cxr().vars[v.ix()].span;
                self.diag(
                    Diag::error(
                        n.span,
                        format!("`{}` is already a local variable of this function", n.name),
                        format!("`{}` sudah menjadi variabel lokal fungsi ini", n.name),
                    )
                    .note(at, "the local variable", "variabel lokalnya"),
                );
                continue;
            }
            self.frame().globals.insert(n.name.clone());
        }
        vec![]
    }

    // -------------------------------------------------------- control flow

    fn if_stmt(&mut self, branches: &'a [(Expr, Block)], orelse: Option<&'a Block>, span: Span) -> TBlock {
        let Some(((test, body), rest)) = branches.split_first() else {
            return orelse.map_or_else(Vec::new, |b| self.block(b));
        };
        let c = self.cond(test);
        if let Some(k) = c.known {
            // Only the branch that fits these types is compiled.
            let mut out = if c.expr.is_literal() { vec![] } else { vec![st(TS::Expr(c.expr), test.span)] };
            let before = self.cxr().quiet;
            self.cx().flow = if k { c.yes } else { c.no };
            out.extend(if k { self.block(body) } else { self.if_stmt(rest, orelse, span) });
            self.cx().quiet = before || self.cxr().flow.dead;
            return out;
        }
        self.cx().flow = c.yes;
        let yes = self.block(body);
        let after = std::mem::replace(self.flow(), c.no);
        let no = self.if_stmt(rest, orelse, span);
        let last = std::mem::take(self.flow());
        self.cx().flow = after.join(last);
        vec![st(TS::If(c.expr, yes, no), span)]
    }

    fn while_stmt(&mut self, cond: &'a Expr, body: &'a Block, orelse: Option<&'a Block>, span: Span) -> TBlock {
        let mut w = scan::writes(body);
        scan::writes_expr(cond, &mut w);
        let own = self.start_loop(&w, span);
        let c = self.cond(cond);
        self.cx().flow = c.yes;
        self.push_loop(own, orelse.is_some(), span);
        let body = self.block(body);
        self.next_round_of_loop();
        let l = self.cx().loops.pop().unwrap_or_default();
        self.cx().flow = c.no;
        self.end_loop(l, orelse, vec![st(TS::Loop { cond: c.expr, body, step: vec![] }, span)], span)
    }

    /// `own` comes from `start_loop`.
    pub(super) fn push_loop(&mut self, own: LoopCx, has_else: bool, span: Span) {
        let flag = has_else.then(|| self.new_var("left", BOOL, span, VarKind::Temp));
        self.cx().loops.push(LoopCx { flag, ..own });
    }

    /// Joins the ways out of the loop in `out`. Its `else` runs unless `break` left it; the
    /// current flow is the one of the normal end.
    pub(super) fn end_loop(&mut self, l: LoopCx, orelse: Option<&'a Block>, mut out: TBlock, span: Span) -> TBlock {
        if let Some(b) = orelse {
            let body = self.block(b);
            match l.flag.filter(|_| !l.breaks.is_empty()) {
                Some(v) => {
                    out.insert(0, st(TS::Let(v, Some(boolean(false, span))), span));
                    out.push(st(TS::If(TExpr::new(TK::Var(v), BOOL, span), vec![], body), span));
                }
                None => out.extend(body),
            }
        }
        let end = std::mem::take(self.flow());
        self.cx().flow = l.breaks.into_iter().fold(end, |a, b| a.join(b));
        out
    }

    fn return_stmt(&mut self, e: Option<&'a Expr>, span: Span) -> TBlock {
        let c = self.cxr();
        let own = c.env.frames.len() == 1;
        if c.in_finally {
            self.err(span, "`return` cannot be used inside `finally`", "`return` tidak bisa dipakai di dalam `finally`");
        }
        if own && matches!(self.insts[self.cxr().inst.ix()].kind, InstKind::Module(_)) {
            if let Some(e) = e {
                self.expr(e, None);
            }
            self.err(span, "`return` works only inside functions", "`return` hanya bisa dipakai di dalam fungsi");
            return vec![];
        }
        let name = self.function_name();
        if own && self.cxr().init.is_some() {
            if let Some(e) = e {
                self.expr(e, None);
                self.err(e.span, "`__init__` cannot return a value", "`__init__` tidak bisa mengembalikan nilai");
            }
            self.init_exit(span);
            let value = self.struct_self(span);
            self.flow().dead = true;
            return vec![st(TS::Return(value), span)];
        }
        let ret = self.frame().ret.clone();
        if ret.gen.is_some() {
            return self.generator_return(e, span);
        }
        let rt = self.t.shallow(ret.ty);
        let done = |s: &mut Self| s.flow().dead = true;
        let open = ret.inferred && !self.strict && !self.cxr().env.is_std;
        let lenient = open && !self.frame().ret.is_async;
        let Some(e) = e else {
            done(self);
            return match self.t.get(rt) {
                TyK::Unit | TyK::Error => vec![st(TS::Return(None), span)],
                TyK::Optional(_) => vec![st(TS::Return(Some(TExpr::new(TK::None, rt, span))), span)],
                // As in Python an `__exit__` without an answer lets the error go on.
                TyK::Bool | TyK::Var(_) if matches!(&*name, "__exit__" | "__aexit__") && self.t.unify(rt, BOOL) => {
                    vec![st(TS::Return(Some(boolean(false, span))), span)]
                }
                // `return` and elsewhere `return 5`: checked again with an optional result.
                _ if open && own => {
                    self.cx().want_ret_opt = true;
                    vec![]
                }
                k => {
                    let mut d = Diag::error(
                        span,
                        format!("`{name}` must return a value here"),
                        format!("`{name}` harus mengembalikan nilai di sini"),
                    )
                    .help(
                        "write `return none` if there is no result; the return type becomes optional",
                        "tulis `return none` jika tidak ada hasil; tipe hasilnya menjadi opsional",
                    );
                    if let Some(first) = ret.first {
                        d = d.note(first, "a value is returned here", "nilai dikembalikan di sini");
                    } else if !matches!(k, TyK::Var(_)) {
                        let shown = self.show(rt);
                        d = d.help(format!("the return type is `{shown}`"), format!("tipe hasilnya `{shown}`"));
                    }
                    self.diag(d);
                    vec![]
                }
            };
        };
        let want = (self.t.open_var(rt).is_none() && self.t.get(rt) != TyK::Unit).then_some(ret.ty);
        // `f.raw` calls itself as `f`.
        let called = name.strip_suffix(".raw");
        if (own || called.is_some()) && self.t.open_var(rt).is_some() {
            self.cx().result = Some(called.unwrap_or(&name).into());
        }
        let x = self.expr(e, want);
        done(self);
        if self.is_mistake(&x) {
            return vec![st(TS::Expr(x), span)];
        }
        if self.frame().ret.first.is_none() {
            self.frame().ret.first = Some(e.span);
        }
        if self.frame().ret.undecided && self.t.open_var(rt).is_some() {
            return vec![st(TS::Expr(x), span)];
        }
        let from = self.concrete_unless_literal(x.ty);
        // What a decorated function gives is known when its wrapper has been checked. The callers do not decide it.
        if let Some(r) = self.coro_result(from).or_else(|| self.async_elem(from)) {
            self.concrete_unless_literal(r);
        }
        if self.t.get(rt) == TyK::Unit && self.frame().ret.is_async && self.is_nothing(from) {
            return vec![st(TS::Expr(x), span), st(TS::Return(None), span)];
        }
        match self.t.get(from) {
            TyK::Never => return vec![st(TS::Expr(x), span)],
            // `return await done()` where `done` gives nothing back
            TyK::NoneT if self.t.get(rt) == TyK::Unit && self.frame().ret.is_async => {
                return vec![st(TS::Expr(x), span), st(TS::Return(None), span)];
            }
            TyK::Unit => {
                if self.t.open_var(rt).is_some() {
                    // The result of a coroutine can be stored, and then it is none.
                    let nothing = if self.frame().ret.is_async { self.nothing_type() } else { UNIT };
                    self.t.unify(rt, nothing);
                }
                if self.is_nothing(rt) {
                    return vec![st(TS::Expr(x), span), st(TS::Return(Some(TExpr::new(TK::None, rt, span))), span)];
                }
                match self.t.get(rt) {
                    TyK::Unit => return vec![st(TS::Expr(x), span), st(TS::Return(None), span)],
                    TyK::Optional(_) if lenient => {
                        return vec![st(TS::Expr(x), span), st(TS::Return(Some(TExpr::new(TK::None, rt, span))), span)];
                    }
                    TyK::Error => {}
                    // `return done()` and elsewhere `return 5`: checked again with an optional result.
                    _ if lenient && own => {
                        self.cx().want_ret_opt = true;
                        return vec![];
                    }
                    _ => {}
                }
            }
            TyK::NoneT if lenient && self.t.get(rt) == TyK::Unit => return vec![st(TS::Expr(x), span), st(TS::Return(None), span)],
            _ => {}
        }
        if self.t.get(rt) == TyK::Unit {
            if lenient && own && !self.t.has_error(from) {
                self.cx().want_ret_opt = true;
                return vec![];
            }
            if !matches!(self.t.get(from), TyK::Error) {
                let shown = self.show(from);
                self.diag(
                    Diag::error(
                        e.span,
                        format!("`{name}` returns nothing, but this is a value of type `{shown}`"),
                        format!("`{name}` tidak mengembalikan apa pun, tetapi ini nilai bertipe `{shown}`"),
                    )
                    .help(format!("declare the result: `-> {shown}`"), format!("deklarasikan hasilnya: `-> {shown}`")),
                );
            }
            return vec![];
        }
        if self.t.open_var(rt).is_some() {
            // `return bad(2)` and below `return "x"`, where nobody knows yet what the local function `bad` gives.
            let waits = own && lenient && matches!(x.kind, TK::CallClosure(..)) && self.t.open_var(from).is_some() && !self.t.open_lit(from);
            if waits && self.put_off(from, e.span) {
                return vec![st(TS::Return(Some(x)), span)];
            }
            if self.frame().ret.is_async && self.t.get(from) == TyK::NoneT && !matches!(x.kind, TK::None) {
                // `return await done()`: the result of `done`, which has none.
                let nothing = self.nothing_type();
                self.t.unify(rt, nothing);
            }
            let x = self.none_is_optional(x);
            let x = self.coerce(x, ret.ty, &Why::Return(name));
            return vec![st(TS::Return(Some(x)), span)];
        }
        self.keeps_default(x.ty, rt, ret.written.as_deref());
        let optional = matches!(self.t.get(from), TyK::NoneT | TyK::Optional(_));
        if ret.inferred && own && optional && !matches!(self.t.get(rt), TyK::Optional(_) | TyK::Error) {
            // The function is checked again with an optional result.
            self.cx().want_ret_opt = true;
            return vec![];
        }
        // Before the first `return` the type is a guess from an earlier pass.
        let why = if ret.inferred && ret.first.is_none() { Why::Element } else { Why::Return(name.clone()) };
        // `return "unknown"` and later `return handlers[name](text)`: nobody knows that this is a text, too.
        if ret.inferred && self.gives_any(x.ty, ret.ty, ret.first.is_none(), &why, x.span) || self.takes_any(from, ret.ty, &why, x.span) {
            return vec![];
        }
        let sure = !ret.inferred && !matches!(self.t.get(rt), TyK::Optional(_));
        let x = if sure { self.sure_stop_value(x, &name) } else { x };
        match self.try_coerce(x, ret.ty) {
            Ok(x) => vec![st(TS::Return(Some(x)), span)],
            Err(x) if self.fits_copied(&x, ret.ty) => {
                let x = self.collected(x, ret.ty);
                vec![st(TS::Return(Some(x)), span)]
            }
            Err(x) if self.widen(x.ty, ret.ty, &why, x.span) => vec![],
            Err(x) => {
                match ret.first.filter(|_| ret.inferred) {
                    Some(first) => {
                        let (a, b) = (self.show(ret.ty), self.show(x.ty));
                        let number = |t: Ty| matches!(self.t.get(self.t.shallow(t)), TyK::Int(_) | TyK::Float(_));
                        let help = if number(ret.ty) && number(x.ty) {
                            ("write `-> float` behind the parameters: every result is a float then", "tulis `-> float` di belakang parameter: semua hasilnya menjadi float")
                        } else {
                            ("all results must have one type; an enum can hold different types", "semua hasil harus setipe; enum bisa memuat tipe yang berbeda")
                        };
                        self.diag(
                            Diag::error(
                                e.span,
                                format!("`{name}` returns `{b}` here but `{a}` in another place"),
                                format!("`{name}` mengembalikan `{b}` di sini tetapi `{a}` di tempat lain"),
                            )
                            .note(first, format!("`{a}` is returned here"), format!("`{a}` dikembalikan di sini"))
                            .help(help.0, help.1),
                        );
                    }
                    // `-> str` and a value that may be none
                    None => match self.present(x, ret.ty, &Why::Return(name.clone())) {
                        Ok(x) => return vec![st(TS::Return(Some(x)), span)],
                        Err(x) => self.mismatch(x.span, x.ty, ret.ty, &Why::Return(name)),
                    },
                }
                vec![]
            }
        }
    }

    /// Head of a type without fixing a literal.
    fn concrete_unless_literal(&mut self, t: Ty) -> Ty {
        if self.t.open_lit(t) { t } else { self.concrete(t) }
    }

    // -------------------------------------------------------------- errors

    pub fn error_type(&mut self) -> Ty {
        match self.d.error_class {
            Some(d) => self.t.mk(TyK::Nom(d, Rc::from([]))),
            None => ERROR,
        }
    }

    /// What `except Exception` lets pass: `SystemExit` and `KeyboardInterrupt`, if something in the program can raise them, and
    /// `class Abort(BaseException)`.
    fn exit_classes(&mut self) -> Vec<Ty> {
        let mut names = self.loaded.exits.clone();
        // It comes out of every `yield` of an asynchronous generator, without being named anywhere.
        let ret = &self.frame().ret;
        if ret.is_async && ret.gen.is_some() && !names.contains(&"GeneratorExit") {
            names.push("GeneratorExit");
        }
        let known = names.iter().filter_map(|n| self.d.scopes[0].get(*n).and_then(|e| e.ty));
        let own = (0..self.d.types.len() as u32).map(DeclId).filter(|d| {
            let t = self.d.ty(*d);
            !self.is_std_mod(t.module) && t.generics.is_empty() && t.base.is_some_and(is_base_exception)
        });
        known.chain(own).collect::<Vec<_>>().into_iter().map(|c| self.t.mk(TyK::Nom(c, Rc::from([])))).collect()
    }

    fn raise_stmt(&mut self, e: Option<&'a Expr>, cause: Option<&'a Expr>, span: Span) -> TBlock {
        let Some(e) = e else {
            let Some(v) = self.cxr().caught.last().copied() else {
                self.err(
                    span,
                    "`raise` without a value works only inside `except`",
                    "`raise` tanpa nilai hanya bisa dipakai di dalam `except`",
                );
                return vec![];
            };
            self.flow().dead = true;
            let x = TExpr::new(TK::Var(v), self.var_ty(v), span);
            return vec![st(TS::Raise(x), span)];
        };
        let base = self.error_type();
        // `raise ValueError` creates the object.
        let class = self.static_entry(e).and_then(|en| en.ty);
        let x = match class {
            Some(d) if self.d.ty(d).kind == TypeKind::Class => {
                let ty = self.open_type(d, None, e.span);
                self.construct_type(ty, e.span)
            }
            _ => self.value(e, None),
        };
        let cause = cause.map(|c| self.cause(c, base));
        self.flow().dead = true;
        let mut ty = self.concrete(x.ty);
        // `raise table[code]("text")`
        let thing = if self.is_json(ty) { self.thing_as(x.clone(), base, Unfit::Type("BaseException")) } else { None };
        let x = match thing {
            Some(x) => {
                ty = base;
                x
            }
            None => x,
        };
        let x = match self.t.get(ty) {
            // `raise last` after a loop that may not have failed: none cannot be raised.
            TyK::Optional(t) if self.is_class(t) && self.upcast_path(t, base).is_some() => {
                ty = t;
                unwrap(x, t, true)
            }
            _ => x,
        };
        let x = match self.t.get(ty) {
            TyK::Error => return vec![],
            TyK::Never => return vec![st(TS::Expr(x), span)],
            TyK::Str => self.construct_std("Error", vec![x], e.span),
            _ => x,
        };
        if matches!(x.kind, TK::Error) {
            return vec![];
        }
        if self.t.has_error(base) || (self.is_class(x.ty) && self.upcast_path(x.ty, base).is_some()) {
            let Some(cause) = cause.filter(|c| !matches!(c.kind, TK::Error)) else {
                return vec![st(TS::Raise(x), span)];
            };
            let kept = self.field(x.ty, crate::modules::CAUSE);
            if kept.is_none() && cause.is_simple() {
                return vec![st(TS::Raise(x), span)];
            }
            let (mut out, x) = self.hoist(x, "e");
            match kept {
                Some((i, t)) => {
                    let place = TExpr::new(TK::Field(x.clone().boxed(), i), t, span);
                    let cause = self.coerce(cause, t, &Why::Value);
                    out.extend(self.assignment(place, cause, span));
                }
                None => out.push(st(TS::Expr(cause), span)),
            }
            out.push(st(TS::Raise(x), span));
            return out;
        }
        let shown = self.show(ty);
        self.diag(
            Diag::error(
                e.span,
                format!("`{shown}` cannot be raised: it is not derived from `Error`"),
                format!("`{shown}` tidak bisa dilempar: bukan turunan `Error`"),
            )
            .help(
                "raise a text or an object of a class such as `class MyError(Error): pass`",
                "lempar sebuah teks atau objek dari kelas seperti `class MyError(Error): pass`",
            ),
        );
        vec![]
    }

    /// `raise e from cause`: errors remember their cause only in a program that asks for it, see `modules::causes`.
    fn cause(&mut self, c: &'a Expr, base: Ty) -> TExpr {
        let x = match self.static_entry(c).and_then(|en| en.ty) {
            Some(d) if self.d.ty(d).kind == TypeKind::Class => {
                let ty = self.open_type(d, None, c.span);
                self.construct_type(ty, c.span)
            }
            _ => self.value(c, None),
        };
        let ty = if let TyK::Optional(t) = self.kind(x.ty) { t } else { x.ty };
        let is_error = self.is_class(ty) && self.upcast_path(ty, base).is_some();
        if !is_error && !matches!(self.kind(x.ty), TyK::NoneT | TyK::Error) && !self.t.has_error(base) {
            let shown = self.show(x.ty);
            self.err(
                c.span,
                format!("the cause of an error is another error or `none`, not `{shown}`"),
                format!("penyebab galat adalah galat lain atau `none` (`kosong`), bukan `{shown}`"),
            );
            return TExpr::error(c.span);
        }
        x
    }

    fn try_stmt(
        &mut self,
        body: &'a Block,
        handlers: &'a [Handler],
        orelse: Option<&'a Block>,
        finally: Option<&'a Block>,
        span: Span,
    ) -> TBlock {
        let plain = || handlers.iter().map(|h| (h, &h.body)).collect();
        let Some(w) = With::of(handlers, finally) else { return self.try_blocks(body, plain(), orelse, finally, span) };
        let ty = self.value(w.object, None).ty;
        let name = if w.close.is_some() { "__exit__" } else { "__aexit__" };
        if self.find_method(ty, name, None).is_none() {
            // `with lock:` for a lock that needs `async with`; reported where the block starts.
            let close = w.close.filter(|_| self.find_method(ty, "__aexit__", None).is_none());
            return self.try_blocks(body, vec![], None, close, span);
        }
        let swallows = self.may_swallow(ty, name);
        let answer = if swallows { w.maybe } else { w.never };
        if swallows && matches!(body.last().map(|s| &s.kind), Some(StmtKind::Return(_) | StmtKind::Raise(..))) {
            self.frame().ret.ended = Some(span);
        }
        self.try_blocks(body, vec![(&handlers[0], answer)], None, Some(w.exit), span)
    }

    /// The method `__exit__` or `__aexit__` of this type or of a class derived from it can return something that is not
    /// false.
    fn may_swallow(&mut self, ty: Ty, name: &str) -> bool {
        fn answers(b: &Block) -> bool {
            b.iter().any(|s| match &s.kind {
                StmtKind::Return(Some(e)) => !matches!(e.kind, ExprKind::None | ExprKind::Bool(false)),
                _ => scan::child_blocks(s).any(answers),
            })
        }
        if self.find_method(ty, name, None).is_some_and(|(f, _)| answers(&self.d.func(f).def.body)) {
            return true;
        }
        let TyK::Nom(d, _) = self.kind(ty) else { return false };
        let mut todo = self.d.ty(d).children.clone();
        while let Some(c) = todo.pop() {
            let t = self.d.ty(c);
            if t.methods.get(name).is_some_and(|fs| fs.iter().any(|f| answers(&self.d.func(*f).def.body))) {
                return true;
            }
            todo.extend(&t.children);
        }
        false
    }

    /// Every handler comes with the block to run.
    fn try_blocks(
        &mut self,
        body: &'a Block,
        handlers: Vec<(&'a Handler, &'a Block)>,
        orelse: Option<&'a Block>,
        finally: Option<&'a Block>,
        span: Span,
    ) -> TBlock {
        let before = self.cxr().flow.clone();
        let w = scan::writes(body);
        let around = self.cxr().handlers.len();
        self.cx().handlers.extend(handlers.iter().map(|h| h.0));
        let mut checked = self.block(body);
        self.cx().handlers.truncate(around);
        let ended = self.ended_in(&checked);
        self.cx().ended.push(ended);
        let mut after = std::mem::take(self.flow());
        // `else` continues where the body ended.
        let done = orelse.map(|_| std::mem::replace(&mut after, Flow { dead: true, ..Flow::default() }));
        // What holds when the body was left somewhere in the middle.
        self.cx().flow = before;
        self.enter_loop(&w);
        let middle = std::mem::take(self.flow());
        let base = self.error_type();
        let mut parts: Vec<(Vec<Ty>, VarId, TBlock)> = vec![];
        let mut covered: Vec<Ty> = vec![];
        let exits = self.exit_classes();
        // An `except Exception` did not take these; a handler that does can stand before it, at `place`.
        let mut left_out: Vec<Ty> = vec![];
        let mut place = 0;
        for (h, block) in &handlers {
            self.cx().flow = middle.clone();
            let mut types = vec![];
            for te in &h.types {
                let t = self.lower_type(te);
                if self.t.has_error(t) {
                    continue;
                }
                if !self.is_class(t) || self.upcast_path(t, base).is_none() {
                    let shown = self.show(t);
                    self.diag(
                        Diag::error(
                            te.span,
                            format!("`{shown}` is not an error class, so it can never be caught"),
                            format!("`{shown}` bukan kelas galat, jadi tidak pernah bisa ditangkap"),
                        )
                        .help("error classes are derived from `Error`", "kelas galat diturunkan dari `Error`"),
                    );
                    continue;
                }
                if !self.cxr().env.is_std && !self.frame().ret.is_async && !self.function_name().contains('~') && &*self.show(t) == "GeneratorExit" {
                    self.diag(
                        Diag::error(
                            te.span,
                            "a generator that is left half way runs only its `finally` blocks",
                            "generator yang ditinggalkan di tengah jalan hanya menjalankan blok `finally`-nya",
                        )
                        .help("write `finally` instead of this `except`", "tulis `finally` sebagai ganti `except` ini"),
                    );
                    continue;
                }
                types.push(t);
            }
            if h.types.is_empty() {
                types.push(base);
            }
            let mut fresh = vec![];
            for t in &types {
                let mut known = false;
                for c in &covered {
                    known |= self.is_subtype(*t, *c);
                }
                known &= !left_out.iter().any(|x| self.is_subtype(*x, *t));
                if !known {
                    fresh.push(*t);
                }
            }
            if fresh.is_empty() && !types.is_empty() && !self.cxr().env.is_std {
                self.diag(Diag::warning(
                    h.span,
                    "this `except` is never reached: earlier ones catch these errors",
                    "`except` ini tidak pernah tercapai: galatnya sudah ditangkap yang sebelumnya",
                ));
            }
            let mut is_late = |x: &Ty| fresh.iter().any(|t| self.is_subtype(*x, *t));
            let (late, rest): (Vec<Ty>, Vec<Ty>) = left_out.iter().partition(|x| is_late(x));
            left_out = rest;
            if late.is_empty() && types.contains(&base) && !takes_all(h) {
                place = parts.len();
                left_out = exits.iter().copied().filter(|x| !covered.iter().any(|c| self.is_subtype(*x, *c))).collect();
            }
            covered.extend(&fresh);
            let ty = match &types[..] {
                [] => ERROR,
                [t] => *t,
                [first, rest @ ..] => {
                    let mut t = *first;
                    for u in rest {
                        t = self.join_types(t, *u).unwrap_or(base);
                    }
                    t
                }
            };
            self.frame().scopes.push(HashMap::default());
            let v = match &h.name {
                Some(n) => self.declare(&n.name, ty, n.span, VarKind::Block),
                None => self.new_var("e", ty, h.span, VarKind::Temp),
            };
            self.flow().set_var(v);
            // A bare `raise` needs the original object even when the name was assigned meanwhile.
            self.cx().caught.push(v);
            let b = self.block(block);
            self.cx().caught.pop();
            self.frame().scopes.pop();
            let end = std::mem::take(self.flow());
            after = after.join(end);
            if !fresh.is_empty() {
                match late[..] {
                    [] => parts.push((types, v, b)),
                    _ => {
                        parts.insert(place, (late, v, b));
                        place += 1;
                    }
                }
            }
        }
        self.cx().ended.pop();
        // `except Stopped`, a subclass of `class Abort(BaseException)`, may stand in front of the `except Exception`.
        let (of_library, own): (Vec<Ty>, Vec<Ty>) = left_out.iter().partition(|x| self.d_of(**x).is_some_and(|d| self.is_std_mod(self.d.ty(d).module)));
        for x in own {
            let v = self.new_var("e", x, span, VarKind::Temp);
            let again = st(TS::Raise(TExpr::new(TK::Var(v), x, span)), span);
            parts.insert(place, (vec![x], v, vec![again]));
        }
        // A handler for more than its class, as `except:` after `except Exception`, needs the wider variable.
        let wide = parts.iter().any(|(types, v, _)| types.len() > 1 || self.t.zonk(self.var_ty(*v)) != self.t.zonk(types[0]));
        let mut catches = if wide {
            vec![self.combine_handlers(parts, base, span)]
        } else {
            parts.into_iter().map(|(t, v, body)| TCatch { class: t[0], var: Some(v), body }).collect()
        };
        for x in of_library {
            let v = self.new_var("e", x, span, VarKind::Temp);
            let again = st(TS::Raise(TExpr::new(TK::Var(v), x, span)), span);
            catches.insert(0, TCatch { class: x, var: Some(v), body: vec![again] });
        }
        let mut rest = vec![];
        if let (Some(b), Some(done)) = (orelse, done) {
            // Errors in `else` are not caught here: it stands behind the `try`.
            self.cx().flow = done;
            rest = self.block(b);
            if !after.dead {
                let ok = self.new_var("ok", BOOL, span, VarKind::Temp);
                let ok = TExpr::new(TK::Var(ok), BOOL, span);
                checked.push(st(TS::Assign(ok.clone(), boolean(true, span)), span));
                rest = vec![st(TS::If(ok, rest, vec![]), span)];
            }
            after = after.join(std::mem::take(self.flow()));
        }
        self.cx().flow = after;
        let finally = finally.map(|f| {
            let normal = std::mem::take(self.flow());
            // It also runs when the body or a handler was left early.
            let mut w = scan::writes(body);
            for (_, block) in &handlers {
                let more = scan::writes(block);
                w.names.extend(more.names);
                w.dels.extend(more.dels);
                w.fields |= more.fields;
            }
            if let Some(b) = orelse {
                let more = scan::writes(b);
                w.names.extend(more.names);
                w.dels.extend(more.dels);
                w.fields |= more.fields;
            }
            self.cx().flow = middle;
            self.enter_loop(&w);
            let start = self.cxr().flow.assigned.clone();
            let loops = std::mem::take(&mut self.cx().loops);
            let outer = std::mem::replace(&mut self.cx().in_finally, true);
            let b = self.block(f);
            self.cx().in_finally = outer;
            self.cx().loops = loops;
            let end = std::mem::take(self.flow());
            let mut flow = normal;
            flow.dead |= end.dead;
            if flow.assigned.len() < end.assigned.len() {
                flow.assigned.resize(end.assigned.len(), 0);
            }
            for (i, bits) in end.assigned.iter().enumerate() {
                flow.assigned[i] |= bits & !start.get(i).copied().unwrap_or(0);
            }
            flow.globs.extend(end.globs);
            flow.fields.extend(end.fields);
            self.cx().flow = flow;
            self.enter_loop(&scan::writes(f));
            b
        });
        if rest.is_empty() {
            if catches.is_empty() && finally.is_none() {
                return vec![st(TS::Block(checked), span)];
            }
            return vec![st(TS::Try { body: checked, catches, finally }, span)];
        }
        let mut all = vec![];
        if let TS::If(TExpr { kind: TK::Var(ok), .. }, ..) = rest[0].kind {
            if self.cxr().vars[ok.ix()].kind == VarKind::Temp {
                all.push(st(TS::Let(ok, Some(boolean(false, span))), span));
            }
        }
        all.push(st(TS::Try { body: checked, catches, finally: None }, span));
        all.extend(rest);
        match finally {
            Some(_) => vec![st(TS::Try { body: all, catches: vec![], finally }, span)],
            None => all,
        }
    }

    /// One `except` for everything that tests the classes itself; used when an `except` names
    /// several classes, whose body must not be compiled twice.
    fn combine_handlers(&mut self, parts: Vec<(Vec<Ty>, VarId, TBlock)>, base: Ty, span: Span) -> TCatch {
        let e = self.new_var("error", base, span, VarKind::Temp);
        self.flow().set_var(e);
        let caught = TExpr::new(TK::Var(e), base, span);
        let mut chain: TBlock = vec![st(TS::Raise(caught.clone()), span)];
        for (types, v, mut body) in parts.into_iter().rev() {
            let ty = self.var_ty(v);
            let same = self.t.zonk(ty) == self.t.zonk(base);
            let value = if same { caught.clone() } else { TExpr::new(TK::Downcast(caught.clone().boxed()), ty, span) };
            body.insert(0, st(TS::Let(v, Some(value)), span));
            let mut test = boolean(false, span);
            for t in types {
                let is = if self.t.zonk(t) == self.t.zonk(base) {
                    boolean(true, span)
                } else {
                    TExpr::new(TK::IsInstance(caught.clone().boxed(), t), BOOL, span)
                };
                test = or(test, is);
            }
            chain = if matches!(test.kind, TK::Bool(true)) { body } else { vec![st(TS::If(test, body, chain), span)] };
        }
        TCatch { class: base, var: Some(e), body: chain }
    }

    // ------------------------------------------------------- small statements

    fn del_stmt(&mut self, e: &'a Expr, span: Span) -> TBlock {
        if let ExprKind::Slice { obj, lo, hi, step } = &e.kind {
            let o = self.value(obj, None);
            if let Some(del) = self.takes_slice(o.ty, "__delitem__", "__delslice__") {
                let s = self.slice_object([lo, hi, step].map(|b| b.as_deref()), span);
                self.forget_items(None);
                return vec![st(TS::Expr(self.method_call_typed(o, del, vec![s], span)), span)];
            }
            let bounds = self.slice_bounds([lo, hi, step].map(|b| b.as_deref()), span);
            self.forget_items(None);
            if matches!(self.kind(o.ty), TyK::List(_)) || self.find_method(o.ty, "__delslice__", Some(3)).is_some() {
                return vec![st(TS::Expr(self.method_call_typed(o, "__delslice__", bounds, span)), span)];
            }
            let shown = self.show(o.ty);
            self.err(span, format!("a slice of `{shown}` cannot be deleted"), format!("irisan `{shown}` tidak bisa dihapus"));
            return vec![];
        }
        let ExprKind::Index { obj, index } = &e.kind else {
            if let ExprKind::Name(n) = &e.kind {
                if let Some(out) = self.del_var(n, e.span) {
                    return out;
                }
            } else {
                self.expr(e, None);
            }
            self.err(
                span,
                "`del` removes elements, `del xs[i]` or `del d[key]`, and variables of the same function",
                "`del` (`hapus`) menghapus elemen, `del xs[i]` atau `del d[kunci]`, dan variabel fungsi yang sama",
            );
            return vec![];
        };
        let o = self.value(obj, None);
        self.forget_items(None);
        self.changes_inside(&o);
        match self.kind(o.ty) {
            TyK::Error => vec![],
            TyK::List(_) if self.slice_in(index).is_some() => {
                let bounds = self.slice_in(index).unwrap_or_default();
                vec![st(TS::Expr(self.method_call_typed(o, "__delslice__", bounds, span)), span)]
            }
            TyK::List(t) => {
                let i = self.expr_to(index, INT, &Why::Index);
                vec![st(TS::Expr(builtin(Builtin::ListRemoveAt, vec![o, i], t, span)), span)]
            }
            TyK::Dict(k, _) => {
                let key = self.expr(index, Some(k));
                let (mut out, o, key) = self.any_key(o, key, k);
                let key = self.coerce(key, k, &Why::Index);
                let (s1, o) = self.hoist(o, "d");
                let (s2, key) = self.hoist(key, "k");
                out.extend(s1.into_iter().chain(s2));
                let kt = self.concrete(key.ty);
                self.need(Op::Repr, kt, span);
                self.note_key(kt);
                let gone = builtin(Builtin::DictRemove, vec![o, key.clone()], BOOL, span);
                let text = TExpr::new(TK::Repr(TExpr { ty: kt, ..key }.boxed()), STR, span);
                let panic = st(TS::Expr(TExpr::new(TK::Stop(Stop::Key, text.boxed()), NEVER, span)), span);
                out.push(st(TS::If(not(gone), vec![panic], vec![]), span));
                out
            }
            _ if self.find_method(o.ty, "__delitem__", Some(1)).is_some() => {
                let x = self.method_call_ast(o, "__delitem__", std::slice::from_ref(&**index), span);
                vec![st(TS::Expr(x), span)]
            }
            _ => {
                self.expr(index, None);
                let shown = self.show(o.ty);
                self.err(
                    span,
                    format!("elements of `{shown}` cannot be deleted"),
                    format!("elemen `{shown}` tidak bisa dihapus"),
                );
                vec![]
            }
        }
    }

    fn assert_stmt(&mut self, cond: &'a Expr, msg: Option<&'a Expr>, span: Span) -> TBlock {
        let c = self.cond(cond);
        self.cx().flow = c.no;
        let text = match msg {
            Some(m) => {
                let x = self.value(m, None);
                self.to_str(x)
            }
            None => str_lit("", span),
        };
        self.cx().flow = c.yes;
        if c.known == Some(false) && !matches!(cond.kind, ExprKind::Bool(_)) {
            // `assert isinstance(n, int)` in a call with a text: the rest may not fit.
            self.flow().dead = true;
            self.cx().quiet = true;
        }
        let panic = st(TS::Expr(TExpr::new(TK::Stop(Stop::Assert, text.boxed()), NEVER, span)), span);
        vec![st(TS::If(not(c.expr), vec![panic], vec![]), span)]
    }

    // ----------------------------------------------------- code nobody calls

    pub(super) fn is_implied(&self, f: FnId) -> bool {
        let d = self.d.func(f);
        matches!(d.owner, FnOwner::Type(t) if self.d.ty(t).implied.get(d.name()) == Some(&f))
    }

    /// Functions whose parameters all have types are checked even if nothing calls them; in the
    /// others only the names are looked up.
    pub(super) fn check_unused(&mut self) {
        let mut exports: HashMap<&'a str, Span> = HashMap::default();
        let mut used: HashSet<FnId> = HashSet::default();
        for i in &self.insts {
            if let InstKind::Fn(f) = i.kind {
                used.insert(f);
            }
        }
        for i in 0..self.d.fns.len() {
            let f = FnId(i as u32);
            let decl = self.d.func(f);
            if decl.is_std || decl.nested.is_some() || self.is_implied(f) {
                continue;
            }
            let (def, module, owner): (&'a ast::FuncDef, _, _) = (decl.def, decl.module, decl.owner);
            let has_self = decl.has_self();
            if def.export {
                self.check_export(f);
                if let Some(first) = exports.insert(&def.name.name, def.name.span) {
                    let name = &def.name.name;
                    self.diags.push(
                        Diag::error(def.name.span, format!("two functions with the name `{name}` are exported"), format!("ada dua fungsi bernama `{name}` yang diekspor"))
                            .note(first, "the other one", "yang satu lagi"),
                    );
                }
            }
            // Methods written for `@dataclass` need not work for fields that nobody compares.
            if used.contains(&f) || def.span == def.name.span {
                continue;
            }
            // A class that others inherit from beside another one may rely on what they have: its methods
            // are checked there.
            if matches!(owner, FnOwner::Type(d) if self.d.ty(d).children.iter().any(|c| self.d.real(*c) == d)) {
                continue;
            }
            if !self.is_annotated(f) {
                self.check_names(def, module, owner);
                continue;
            }
            let owner_ty = match owner {
                FnOwner::None => None,
                FnOwner::Type(d) => {
                    let ty = self.t.mk(TyK::Nom(d, Rc::from([])));
                    Some(self.visible(ty))
                }
                FnOwner::Extend(e) => {
                    let te = self.d.extends[e.ix()].ty;
                    Some(self.lower_type_in(te, module, &[]))
                }
            };
            let params: Vec<Ty> = def.params[usize::from(has_self)..]
                .iter()
                .filter_map(|p| p.ty.as_ref())
                .map(|t| self.lower_type_in(t, module, &[]))
                .collect();
            if owner_ty.into_iter().chain(params.iter().copied()).any(|t| self.t.has_error(t)) {
                continue;
            }
            if owner_ty.into_iter().chain(params.iter().copied()).any(|t| self.is_never_made(t, def.name.span)) {
                self.check_names(def, module, owner);
                continue;
            }
            match owner_ty {
                Some(o) => self.instantiate_method(f, o, params, def.name.span),
                None => self.instantiate(f, None, vec![], params, def.name.span),
            };
        }
        // Defaults and constants of types nobody uses.
        for i in 0..self.d.types.len() {
            let d = DeclId(i as u32);
            if self.d.ty(d).generics.is_empty() && !self.is_std_mod(self.d.ty(d).module) {
                let ty = self.t.mk(TyK::Nom(d, Rc::from([])));
                self.fields(ty);
                for v in 0..self.d.ty(d).variants.len() {
                    self.variant_fields(ty, v);
                }
            }
        }
    }

    /// `class C` with `def __init__(self, v): self.v = v`, and the program makes no `C`: nobody can tell the type of `v`.
    fn is_never_made(&mut self, class: Ty, at: Span) -> bool {
        if !self.is_class(class) || !self.unused_class(class) {
            return false;
        }
        self.infer_fields(class, at);
        self.fields(class).into_iter().any(|f| self.t.open_var(f.1).is_some())
    }

    fn check_export(&mut self, f: FnId) {
        let def: &'a ast::FuncDef = self.d.func(f).def;
        for p in def.params.iter().filter(|p| p.ty.is_none()) {
            self.diags.push(
                Diag::error(
                    p.name.span,
                    format!("parameter `{}` of the exported function `{}` needs a type", p.name.name, def.name.name),
                    format!("parameter `{}` dari fungsi ekspor `{}` memerlukan tipe", p.name.name, def.name.name),
                )
                .help(format!("for example `{}: int`", p.name.name), format!("misalnya `{}: int`", p.name.name)),
            );
        }
        if let Some(g) = def.generics.first() {
            self.diags.push(Diag::error(g.span, "exported functions cannot be generic", "fungsi ekspor tidak bisa generik"));
        }
    }

    /// The module knows this name, whatever it stands for.
    pub(super) fn is_name_of(&self, name: &str, module: ModId) -> bool {
        matches!(name, "__name__" | "__doc__" | "super")
            || self.d.lookup(module, name).is_some()
            || is_basic_type(name)
            || self.d.types.iter().any(|t| t.variants.iter().any(|v| v.is_named(name)))
    }

    fn check_names(&mut self, def: &'a ast::FuncDef, module: ModId, owner: FnOwner) {
        let mut known: HashSet<Name> = def.generics.iter().map(|g| g.name.clone()).collect();
        if let FnOwner::Type(d) = owner {
            known.extend(self.d.ty(d).generics.iter().cloned());
        }
        if let FnOwner::Extend(e) = owner {
            type_names(self.d.extends[e.ix()].ty, &mut known);
        }
        known.extend(def.cls.iter().map(|c| c.name.clone()));
        for (name, span) in scan::unbound_names(&def.params, &def.body) {
            // Names with a point are made by the compiler, `f.cache` for `@cache`.
            if known.contains(&name) || name.contains('.') || self.is_name_of(&name, module) {
                continue;
            }
            let mut d = Diag::error(span, format!("unknown name `{name}`"), format!("nama `{name}` tidak dikenal"));
            let names = self.d.visible_names(module);
            if matches!(owner, FnOwner::Type(t) if self.d.has_member(t, &name)) {
                d = super::exprs::needs_self(d, &name, false);
            } else if let Some(b) = scan::best_match(&name, names.iter().map(|n| &**n)) {
                d = d.help(format!("did you mean `{b}`?"), format!("maksud Anda `{b}`?"));
            }
            self.diags.push(d);
        }
    }
}

fn type_names(te: &ast::TypeExpr, out: &mut HashSet<Name>) {
    match &te.kind {
        ast::TypeExprKind::Name { path, args } => {
            out.insert(path[0].name.clone());
            args.iter().for_each(|a| type_names(a, out));
        }
        ast::TypeExprKind::Optional(t) | ast::TypeExprKind::Weak(t) => type_names(t, out),
        ast::TypeExprKind::Tuple(ts) => ts.iter().for_each(|t| type_names(t, out)),
        ast::TypeExprKind::Func { params, ret } => {
            params.iter().for_each(|t| type_names(t, out));
            ret.iter().for_each(|t| type_names(t, out));
        }
    }
}

fn is_ignored(target: &Expr) -> bool {
    matches!(&target.kind, ExprKind::Name(n) if &**n == "_")
}

/// The parts of the `try` that the parser makes of `with`, see `with_stmt` there.
struct With<'a> {
    object: &'a Expr,
    maybe: &'a Block,
    never: &'a Block,
    exit: &'a Block,
    /// None for `async with`.
    close: Option<&'a Block>,
}

impl<'a> With<'a> {
    fn of(handlers: &'a [Handler], finally: Option<&'a Block>) -> Option<Self> {
        let [Handler { name: Some(n), body, .. }] = handlers else { return None };
        if !n.name.starts_with("__error") {
            return None;
        }
        let two = |b: &'a Block| match &b[..] {
            [Stmt { kind: StmtKind::If { branches, orelse: Some(no) }, .. }] if branches.len() == 1 => Some((&branches[0].0, &branches[0].1, no)),
            _ => None,
        };
        let (object, maybe, never) = two(body)?;
        let finally = finally?;
        let (exit, close) = two(finally).map_or((finally, None), |(_, exit, close)| (exit, Some(close)));
        Some(With { object, maybe, never, exit, close })
    }
}
