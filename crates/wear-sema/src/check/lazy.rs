//! Values that are made one after the other, where the program can tell the difference:
//! `out.extend(x for x in xs if x not in out)`, `for n in map(parse, lines)`, `any(map(ready, tasks))`.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::iter::{IterSrc, Src};
use super::*;
use wear_syntax::ast::{Expr, ExprKind, Stmt};

/// Functions of the library that may stop before the last element, or call something between two elements.
const STOPS: [&str; 4] = ["any", "all", "next", "iter"];

/// The fields in the `self.field[key]` of a statement
fn lookups(s: &Stmt, me: &Name, key: &Name, out: &mut Vec<Name>) {
    fn of(e: &Expr, me: &Name, key: &Name, out: &mut Vec<Name>) {
        if let ExprKind::Index { obj, index } = &e.kind {
            if let (ExprKind::Attr { obj, name, .. }, ExprKind::Name(k)) = (&obj.kind, &index.kind) {
                if k == key && matches!(&obj.kind, ExprKind::Name(n) if n == me) {
                    out.push(name.name.clone());
                }
            }
        }
        scan::each_child(e, &mut |x| of(x, me, key, out));
    }
    scan::stmt_exprs(s).into_iter().for_each(|e| of(e, me, key, out));
    scan::child_blocks(s).into_iter().flatten().for_each(|s| lookups(s, me, key, out));
}

impl<'a> Checker<'a> {
    /// Values of this type make their elements when they are asked for them: generators, objects of the program's
    /// classes, but not the containers of the library.
    pub(super) fn is_lazy(&mut self, t: Ty) -> bool {
        let t = self.concrete(t);
        let TyK::Nom(d, _) = self.t.get(t) else { return false };
        if self.is_json(t) {
            return self.holds_steps();
        }
        let sized = self.is_std_mod(self.d.ty(d).module) && self.find_method(t, "__len__", Some(0)).is_some();
        !sized && self.find_method(t, "__held__", Some(0)).is_none() && self.collects(t, false) && !self.only_looks_up(t)
    }

    /// `def __getitem__(self, name): return self.by_name[name]` in a class without `__iter__`, where the keys of the dict
    /// are no numbers: among values of any kind nobody can walk through such an object.
    fn only_looks_up(&mut self, t: Ty) -> bool {
        if ["__iter__", "__next__"].iter().any(|m| self.find_method(t, m, Some(0)).is_some()) {
            return false;
        }
        let Some((f, _)) = self.find_method(t, "__getitem__", Some(1)) else { return false };
        let def = self.d.func(f).def;
        let [me, key] = &def.params[..] else { return false };
        let mut found = vec![];
        for s in &def.body {
            lookups(s, &me.name.name, &key.name.name, &mut found);
        }
        let fields = self.fields(t);
        found.into_iter().any(|name| {
            let Some(ty) = fields.iter().find(|f| f.0 == name).map(|f| self.t.shallow(f.1)) else { return false };
            let TyK::Dict(k, _) = self.t.get(ty) else { return false };
            if self.t.open_var(k).is_some() && self.put_off(k, key.name.span) {
                return true;
            }
            !self.is_json(k) && !matches!(self.t.get(k), TyK::Int(_) | TyK::Float(_) | TyK::Bool | TyK::Var(_) | TyK::Error)
        })
    }

    // ------------------------------------------------- `extend` and `update`

    /// `xs.extend(generator)`, `d.update(generator)`, `s.update(generator)`: each element is there before the next one
    /// is made, and stays if that fails.
    pub(super) fn add_each(&mut self, o: &TExpr, ty: Ty, name: &str, mut args: Vec<CallArg<'a>>, span: Span) -> Result<TExpr, Vec<CallArg<'a>>> {
        let elem = match (self.t.get(ty), name) {
            (TyK::List(t), "extend") | (TyK::Set(t), "update") => t,
            (TyK::Dict(k, v), "update") => self.t.tuple(vec![k, v]),
            _ => return Err(args),
        };
        let [CallArg { name: None, value }] = &mut args[..] else { return Err(args) };
        if self.cxr().env.is_std {
            return Err(args);
        }
        let x = match value {
            Av::T(x) => x.clone(),
            Av::E(e) => match {
                self.cx().collecting = matches!(e.kind, ExprKind::Cond { .. }).then_some(e.span);
                self.added_values(e, elem, Some(ty))
            } {
                Some(x) => x,
                None => return Err(args),
            },
            _ => return Err(args),
        };
        let pairs = matches!(self.t.get(ty), TyK::Dict(..));
        let mapping = |s: &mut Self| ["keys", "items"].iter().any(|m| s.find_method(x.ty, m, Some(0)).is_some());
        if !self.is_lazy(x.ty) || pairs && mapping(self) {
            *value = Av::T(x);
            return Err(args);
        }
        let (first, o) = self.temp("o", o.clone());
        let Some(i) = self.iter_value(x) else { return Ok(TExpr::error(span)) };
        let IterSrc { setup, src, .. } = self.to_walk(i, span);
        let Src::Walk { cond, elem: x, step, .. } = src else { return Ok(TExpr::error(span)) };
        let put = match self.t.get(ty) {
            TyK::List(_) => self.method_call_typed(o, "append", vec![x], span),
            TyK::Set(_) => self.method_call_typed(o, "add", vec![x], span),
            _ => self.prelude_call("__put_pair", vec![o, x], span),
        };
        self.after_call();
        let body = vec![TStmt { kind: TS::Expr(put), span }];
        let mut out = vec![first];
        out.extend(setup);
        out.push(TStmt { kind: TS::Loop { cond, body, step }, span });
        Ok(block(out, TExpr::new(TK::Zero, UNIT, span)))
    }

    /// What is added to a container: a generator with elements `elem` if the expression can be one. None for
    /// expressions that are something else in any case, such as `[1, 2]`.
    pub(super) fn added_values(&mut self, e: &'a Expr, elem: Ty, whole: Option<Ty>) -> Option<TExpr> {
        match &e.kind {
            ExprKind::GenExp { .. } => {
                let want = self.iter_type(elem);
                Some(self.expr(e, Some(want)))
            }
            ExprKind::Call { .. } => Some(self.one_by_one(e).unwrap_or_else(|| self.expr(e, whole))),
            ExprKind::Name(_) | ExprKind::Attr { .. } | ExprKind::Index { .. } | ExprKind::Cond { .. } | ExprKind::Await(_) => Some(self.expr(e, whole)),
            _ => None,
        }
    }

    // --------------------------------------------------- `map` and `filter`

    /// `map(f, xs)`, `filter(f, xs)`, `zip(xs, ys)` or `enumerate(xs)` as a generator. As a value they are lists, which
    /// can be walked over several times, but where nothing but the next element is needed they only make that one.
    pub(super) fn one_by_one(&mut self, e: &'a Expr) -> Option<TExpr> {
        let (name, args) = self.made_of_others(e)?;
        let span = e.span;
        let mut inner: Vec<CallArg<'a>> = vec![];
        for (i, a) in args.iter().enumerate() {
            let walked = match name {
                "map" | "filter" => i > 0,
                "enumerate" => i == 0,
                "zip" => a.name.is_none(),
                _ => false,
            };
            let x = if walked { self.one_by_one(&a.value) } else { None };
            inner.push(CallArg { name: a.name.as_ref(), value: x.map_or(Av::E(&a.value), Av::T) });
        }
        if name == "map" && inner.len() == 2 {
            if let Some(list) = self.map_mixed(&mut inner, span) {
                return Some(self.prelude_call("iter", vec![list], span));
            }
        }
        if let ("filter", ExprKind::Lambda { body: ast::LambdaBody::Expr(x), .. }) = (name, &args[0].value.kind) {
            self.truths.extend([x.span]);
        }
        // `strict=true` belongs to functions that are generators already.
        let count = if name == "zip" && args.iter().any(|a| a.name.is_some()) { usize::MAX } else { inner.len() };
        let fs = self.d.scopes[0].get(&*format!("__{name}")).map(|e| e.funcs.clone()).unwrap_or_default();
        let fits = |f: &&FnId| {
            let params = &self.d.func(**f).def.params;
            count <= params.len() && count >= params.iter().filter(|p| p.default.is_none()).count()
        };
        let x = match fs.iter().find(fits) {
            Some(f) => self.call_fns(&[*f], None, &[], inner, None, span),
            None => {
                let all = self.d.scopes[0].get(name).map(|e| e.funcs.clone()).unwrap_or_default();
                self.call_fns(&all, None, &[], inner, None, span)
            }
        };
        if matches!(x.kind, TK::Error) || self.is_iterator(x.ty) { Some(x) } else { Some(self.prelude_call("iter", vec![x], span)) }
    }

    /// Name and arguments of a call of one of these functions of the library.
    fn made_of_others(&mut self, e: &'a Expr) -> Option<(&'a str, &'a [ast::Arg])> {
        let ExprKind::Call { callee, args } = &e.kind else { return None };
        let ExprKind::Name(n) = &callee.kind else { return None };
        if !matches!(&**n, "map" | "filter" | "zip" | "enumerate" | "reversed") || args.iter().any(|a| matches!(a.value.kind, ExprKind::Star(_))) {
            return None;
        }
        if matches!(&**n, "map" | "filter") && (args.len() < 2 || args.iter().any(|a| a.name.is_some())) || args.is_empty() {
            return None;
        }
        let Res::Entry(en) = self.resolve(n) else { return None };
        let ours = en.var.is_none() && en.funcs.first().is_some_and(|f| self.d.func(*f).module == crate::modules::PRELUDE);
        ours.then_some((&**n, &args[..]))
    }

    /// The value of `e`, where only its elements are of interest and the first ones may be enough: `3 in map(f, xs)`.
    pub(super) fn looked_through(&mut self, e: &'a Expr) -> TExpr {
        let lazy = matches!(self.made_of_others(e), Some(("map" | "filter", _)));
        lazy.then(|| self.one_by_one(e)).flatten().unwrap_or_else(|| self.value(e, None))
    }

    /// A call of `map` or `filter` is somewhere among what such a call walks over, as in `map(f, filter(g, xs))`:
    /// then the calls of `f` and `g` take turns.
    fn takes_turns(&mut self, e: &'a Expr) -> bool {
        let Some((_, args)) = self.made_of_others(e) else { return false };
        args.iter().any(|a| match self.made_of_others(&a.value) {
            Some(("map" | "filter", _)) => true,
            _ => self.takes_turns(&a.value),
        })
    }

    /// The library function only asks its arguments for their elements.
    pub(super) fn only_walks(&self, module: ModId, name: &str) -> bool {
        const ALL: [&str; 15] = ["any", "all", "sum", "min", "max", "list", "set", "tuple", "dict", "sorted", "enumerate", "zip", "map", "filter", "reversed"];
        let name = name.strip_prefix("__").unwrap_or(name);
        match &*self.loaded.mods[module.0 as usize].name {
            "itertools" => name != "repeat",
            "functools" => name == "reduce",
            "collections" => !matches!(name, "append" | "appendleft" | "insert"),
            "heapq" | "statistics" => true,
            _ => module == crate::modules::PRELUDE && ALL.contains(&name),
        }
    }

    /// `iter(obj)` in the program is what `obj.__iter__()` returns. The library itself wants a generator, which a second
    /// loop goes on with.
    pub(super) fn own_iterator(&mut self, f: FnId, args: &[CallArg<'a>]) -> FnId {
        let decl = self.d.func(f);
        if decl.module != crate::modules::PRELUDE || &**decl.name() != "iter" || self.cxr().env.is_std || args.len() != 1 {
            return f;
        }
        self.d.scopes[0].get("__iter_of").and_then(|e| e.funcs.first().copied()).unwrap_or(f)
    }

    /// An object whose elements come from `obj[0]`, `obj[1]` and so on, by methods that the program wrote.
    pub(super) fn is_sequence(&mut self, t: Ty) -> bool {
        let t = self.concrete(t);
        ["__len__", "__getitem__"].iter().all(|m| self.find_method(t, m, None).is_some_and(|(f, _)| !self.d.func(f).is_std))
    }

    /// Arguments of the library function `f` that are better made one by one.
    pub(super) fn lazy_args(&mut self, f: FnId, args: &mut [CallArg<'a>]) {
        let decl = self.d.func(f);
        let prelude = decl.module == crate::modules::PRELUDE;
        let name = decl.name().clone();
        let steps = &*self.loaded.mods[decl.module.0 as usize].name == "itertools";
        if !decl.is_std || self.cxr().env.is_std || !prelude && !steps {
            return;
        }
        let always = steps || STOPS.contains(&&*name);
        for a in args {
            let Av::E(e) = a.value else { continue };
            let Some((of, _)) = self.made_of_others(e) else { continue };
            if (always && (&*name == "next" || matches!(of, "map" | "filter")) || self.takes_turns(e)) && !matches!(&*name, "map" | "filter" | "zip" | "enumerate") {
                if let Some(x) = self.one_by_one(e) {
                    a.value = Av::T(x);
                }
            }
        }
    }
}
