//! Generators: `yield`, the type `iter[T]`, and generator expressions.
//!
//! A function with `yield` in its body has the return type `iter[T]`; its body is checked like any
//! other, and only `wear_sema::generators` turns it into an object that can stop and go on.

use super::exprs::*;
use super::iter::{IterSrc, Src};
use super::*;
use wear_syntax::ast::{CompClause, Expr, ExprKind, FuncDef};

/// The iteration of the first loop of a generator expression.
#[derive(Clone)]
pub struct GenHead {
    /// What the generator does with it when it starts; the rest was evaluated where it was created.
    setup: TBlock,
    cond: TExpr,
    elem: TExpr,
    step: TBlock,
    /// Variables with the values from outside: the parameters.
    vars: Vec<VarId>,
}

fn st(kind: TS, span: Span) -> TStmt {
    TStmt { kind, span }
}

impl<'a> Checker<'a> {
    pub fn iter_type(&mut self, elem: Ty) -> Ty {
        match self.d.iter_class {
            Some(d) => self.t.mk(TyK::Nom(d, Rc::from([elem]))),
            None => ERROR,
        }
    }

    /// The element type if this is a generator.
    pub fn iter_elem(&self, t: Ty) -> Option<Ty> {
        match self.t.kind_ref(t) {
            TyK::Nom(d, args) if Some(*d) == self.d.iter_class => args.first().copied(),
            _ => None,
        }
    }

    /// Help for things that only a list can do.
    pub fn about_generator(&mut self, d: Diag, t: Ty) -> Diag {
        if self.iter_elem(t).is_none() {
            return self.about_coroutine(d, t);
        }
        d.help(
            "a generator only gives one element after the other: `next(g)` takes the next one, `list(g)` collects them all",
            "generator hanya memberi elemen satu per satu: `next(g)` mengambil yang berikutnya, `list(g)` mengumpulkan semuanya",
        )
    }

    /// `next` works on it: a generator or an object with `__next__`.
    pub fn is_iterator(&mut self, t: Ty) -> bool {
        self.t.has_error(t) || self.find_method(t, "__next__", Some(0)).is_some()
    }

    /// What a function with `yield` gives.
    pub(super) fn is_generator(&self, t: Ty) -> bool {
        self.iter_elem(t).is_some() || self.is_sending(t)
    }

    /// A generator that gets values, see `sends.rs`.
    pub(super) fn is_sending(&self, t: Ty) -> bool {
        matches!(self.t.kind_ref(t), TyK::Nom(d, _) if self.d.stop_classes.is_some_and(|c| c[2] == *d))
    }

    /// [`Checker::is_iterator`], or a value of any kind in a program that puts generators among them.
    pub(super) fn may_step(&mut self, t: Ty) -> bool {
        self.is_iterator(t) || self.is_json(t) && self.holds_steps()
    }

    /// Return type of a function with `yield`.
    pub fn generator_ret(&mut self, def: &FuncDef, module: ModId, generics: &[(Name, Ty)], site: late::Site) -> Ty {
        let Some(te) = &def.ret else {
            let t = self.open_iter(&def.body, site);
            return match self.iter_elem(t) {
                Some(elem) if def.is_async => self.async_type(elem),
                _ => t,
            };
        };
        let t = self.lower_ret_in(te, module, generics);
        if def.is_async && (self.async_elem(t).is_some() || self.t.has_error(t)) {
            return t;
        }
        if !def.is_async && (self.iter_elem(t).is_some() || self.t.has_error(t)) {
            return t;
        }
        let shown = self.show(t);
        let elem = match self.t.get(t) {
            TyK::List(e) | TyK::Set(e) | TyK::Optional(e) => self.iter_elem(e).unwrap_or(e),
            TyK::Unit => INT,
            _ => t,
        };
        let name = &def.name.name;
        if def.is_async {
            let elem = self.iter_elem(t).unwrap_or(elem);
            let want = self.async_type(elem);
            let want = self.show(want);
            self.diag(
                Diag::error(
                    te.span,
                    format!("`{name}` contains `yield`, so it returns an asynchronous generator, not `{shown}`"),
                    format!("`{name}` memuat `yield` (`hasilkan`), jadi hasilnya generator asinkron, bukan `{shown}`"),
                )
                .help(format!("write `-> {want}`"), format!("tulis `-> {want}`")),
            );
            return self.async_type(ERROR);
        }
        let want = self.iter_type(elem);
        let want = self.show(want);
        self.diag(
            Diag::error(
                te.span,
                format!("`{name}` contains `yield`, so it returns a generator, not `{shown}`"),
                format!("`{name}` memuat `yield` (`hasilkan`), jadi hasilnya generator, bukan `{shown}`"),
            )
            .help(
                format!("write `-> {want}`; `list({name}(...))` makes a list of all elements"),
                format!("tulis `-> {want}`; `list({name}(...))` membuat list dari semua elemen"),
            ),
        );
        self.iter_type(ERROR)
    }

    /// `iter[?]` for a body whose `yield` statements will fix the element type.
    pub fn open_iter(&mut self, body: &ast::Block, site: late::Site) -> Ty {
        let v = self.open_at(site);
        let elem = if scan::yields_none(body) { self.t.optional(v) } else { v };
        self.iter_type(elem)
    }

    /// Element type for the frame of a function that returns `ret`.
    pub fn yield_type(&self, yields: bool, ret: Ty) -> Option<Ty> {
        if yields { self.iter_elem(ret).or(self.async_elem(ret)).or(Some(ERROR)) } else { None }
    }

    // ----------------------------------------------------------- statements

    /// Name and element type of the generator around a `yield`; reports places without one.
    fn generator_here(&mut self, span: Span) -> Option<(String, Ty)> {
        let elem = self.frame().ret.gen;
        let own = self.cxr().env.frames.len() == 1;
        if own && self.cxr().init.is_some() {
            self.err(span, "`__init__` cannot be a generator", "`__init__` tidak bisa menjadi generator");
            return None;
        }
        let Some(elem) = elem else {
            self.err(span, "`yield` works only inside functions", "`yield` (`hasilkan`) hanya bisa dipakai di dalam fungsi");
            return None;
        };
        if self.cxr().in_finally {
            self.diag(
                Diag::error(span, "`yield` cannot be used inside `finally`", "`yield` tidak bisa dipakai di dalam `finally`").help(
                    "a `finally` block must run to its end, also when nobody asks for more elements",
                    "blok `finally` harus berjalan sampai selesai, juga ketika tidak ada yang meminta elemen lagi",
                ),
            );
            return None;
        }
        Some((self.function_name(), elem))
    }

    /// Name of the innermost function, for messages.
    pub fn function_name(&self) -> String {
        match self.cxr().env.frames.last().and_then(|f| f.lambda) {
            Some(l) => self.lambdas[l.ix()].name.clone(),
            None => match &self.insts[self.cxr().inst.ix()].kind {
                InstKind::Fn(f) => self.d.func(*f).name().to_string(),
                _ => String::new(),
            },
        }
    }

    pub fn yield_stmt(&mut self, e: Option<&'a Expr>, span: Span) -> TBlock {
        let Some((name, elem)) = self.generator_here(span) else {
            if let Some(e) = e {
                self.expr(e, None);
            }
            return vec![];
        };
        let want = self.t.open_var(elem).is_none().then_some(elem);
        let x = match e {
            Some(e) => {
                let x = self.expr(e, want);
                self.or_none(x)
            }
            None => TExpr::new(TK::None, NONE_T, span),
        };
        self.yield_value(x, elem, name, span)
    }

    /// Sends a value out. The first one fixes the element type.
    fn yield_value(&mut self, x: TExpr, elem: Ty, name: String, span: Span) -> TBlock {
        let at = x.span;
        if *self.t.kind_ref(x.ty) == TyK::Never {
            return vec![st(TS::Expr(x), span)];
        }
        let ret = self.frame().ret.clone();
        if ret.first.is_none() {
            self.frame().ret.first = Some(at);
        }
        let x = if self.t.open_var(elem).is_some() {
            let x = self.none_is_optional(x);
            self.coerce(x, elem, &Why::Return(name))
        } else {
            let from = if self.t.open_lit(x.ty) { x.ty } else { self.concrete(x.ty) };
            let optional = matches!(self.t.kind_ref(from), TyK::NoneT | TyK::Optional(_));
            let own = self.cxr().env.frames.len() == 1;
            if ret.inferred && own && optional && !matches!(self.t.kind_ref(elem), TyK::Optional(_) | TyK::Error) {
                // The function is checked again with optional elements.
                self.cx().want_ret_opt = true;
                self.after_call();
                return vec![];
            }
            if ret.inferred && self.gives_any(x.ty, elem, ret.first.is_none(), &Why::Element, at) {
                return vec![];
            }
            match self.try_coerce(x, elem) {
                Ok(x) => x,
                Err(x) if self.widen(x.ty, elem, &Why::Return(name.clone()), at) => return vec![],
                Err(x) => {
                    let (a, b) = (self.show(elem), self.show(x.ty));
                    let mut d = Diag::error(
                        at,
                        format!("`{name}` yields `{b}` here, but its elements are `{a}`"),
                        format!("`{name}` menghasilkan `{b}` di sini, padahal elemennya `{a}`"),
                    );
                    if let Some(first) = ret.first.filter(|_| ret.inferred) {
                        d = d.note(first, format!("`{a}` is yielded here"), format!("`{a}` dihasilkan di sini"));
                    }
                    self.diag(d.help(
                        "all elements must have one type; an enum can hold different types",
                        "semua elemen harus setipe; enum bisa memuat tipe yang berbeda",
                    ));
                    return vec![];
                }
            }
        };
        // Other code runs before this function goes on.
        self.after_call();
        let mut out = vec![st(TS::Yield(x), span)];
        if self.frame().ret.is_async {
            let closing = self.prelude_call("__closing", vec![], span);
            let exit = self.construct_std("GeneratorExit", vec![], span);
            out.push(st(TS::If(closing, vec![st(TS::Raise(exit), span)], vec![]), span));
        }
        out
    }

    /// `yield from xs` is a loop that sends every element out.
    pub fn yield_from(&mut self, e: &'a Expr, span: Span) -> TBlock {
        let Some((name, elem)) = self.generator_here(span) else {
            self.expr(e, None);
            return vec![];
        };
        // `yield from [1, none]` in a generator of `int?`.
        let simple = [INT, STR, BOOL].map(|t| self.t.get(t)).contains(&self.t.get(elem));
        let plain = simple || self.t.open_var(elem).is_some() || self.t.open_lit(elem);
        let hint = match e.kind {
            _ if plain => None,
            ExprKind::Call { .. } | ExprKind::Name(_) | ExprKind::Attr { .. } => None,
            ExprKind::GenExp { .. } => Some(self.iter_type(elem)),
            _ => Some(self.t.list(elem)),
        };
        let src = match hint {
            Some(t) => {
                let x = self.value(e, Some(t));
                self.iter_value(x)
            }
            None => self.iter_expr(e),
        };
        let Some(IterSrc { mut setup, src, .. }) = src else { return vec![] };
        let (Src::Range { elem: x, .. } | Src::Walk { elem: x, .. }) = &src;
        let body = self.yield_value(TExpr { span: e.span, ..x.clone() }, elem, name, span);
        setup.push(match src {
            Src::Range { var, start, end, step, .. } => st(TS::ForRange { var, start, end, step, body }, span),
            Src::Walk { cond, step, .. } => st(TS::Loop { cond, body, step }, span),
        });
        // One block: the temporaries end here.
        vec![st(TS::Block(setup), span)]
    }

    /// `return x` in a generator.
    pub fn generator_return(&mut self, e: Option<&'a Expr>, span: Span) -> TBlock {
        if let Some(e) = e.filter(|e| !matches!(e.kind, ExprKind::None)) {
            self.expr(e, None);
            self.diag(
                Diag::error(
                    e.span,
                    "a generator hands its values out with `yield`; `return` only ends it",
                    "generator memberikan nilainya dengan `yield` (`hasilkan`); `return` hanya mengakhirinya",
                )
                .help("write `yield x` and then `return`", "tulis `hasilkan x`, lalu `kembalikan` saja"),
            );
        }
        self.flow().dead = true;
        vec![st(TS::Return(None), span)]
    }

    /// A generator that gets values where one that does not is needed: only its elements count.
    pub fn plain_generator(&mut self, e: TExpr, to: Ty) -> Result<TExpr, TExpr> {
        let (Some(elem), Some([_, _, sending])) = (self.iter_elem(to), self.d.stop_classes) else { return Err(e) };
        let ty = self.concrete(e.ty);
        match self.t.get(ty) {
            TyK::Nom(d, args) if d == sending && self.t.unify(args[0], elem) => {
                let span = e.span;
                let e = self.settled(e);
                Ok(self.prelude_call("__steps_of", vec![e], span))
            }
            _ => Err(e),
        }
    }

    /// `for x in g`, `sum(g)` where `g` is a generator that can get values: these only ask for its elements.
    pub fn steps_of(&mut self, x: TExpr) -> TExpr {
        let ty = self.concrete(x.ty);
        let sending = self.d.stop_classes.map(|c| c[2]);
        if !matches!(self.t.kind_ref(ty), &TyK::Nom(d, _) if Some(d) == sending) {
            return x;
        }
        let span = x.span;
        self.prelude_call("__steps_of", vec![x], span)
    }

    /// The results of the generators that are asked for a value in a block.
    pub fn ended_in(&mut self, b: &TBlock) -> Vec<Ty> {
        let Some([_, _, sending]) = self.d.stop_classes else { return vec![] };
        let mut found = vec![];
        crate::uses::visit(
            b,
            &mut |x| {
                if let TK::Call(_, xs) | TK::CallMethod(_, xs) = &x.kind {
                    found.extend(xs.first().map(|x| x.ty));
                }
            },
            &mut |_| {},
        );
        let of = |s: &Self, t| if let TyK::Nom(d, args) = s.t.get(t) { args.get(2).copied().filter(|_| d == sending) } else { None };
        found.into_iter().filter_map(|t| of(self, t)).collect()
    }

    /// `return e.value` in a function that declares its result: only a generator that has ended before has no value.
    pub(super) fn sure_stop_value(&mut self, x: TExpr, name: &str) -> TExpr {
        fn is_stop(x: &TExpr, with: DeclId, t: &Types) -> bool {
            match &x.kind {
                TK::Block(_, x) => is_stop(x, with, t),
                TK::Cond(test, ..) => matches!(&test.kind, TK::IsInstance(_, c) if matches!(t.kind_ref(*c), TyK::Nom(d, _) if *d == with)),
                _ => false,
            }
        }
        let (Some([_, with, _]), TyK::Optional(t)) = (self.d.stop_classes, self.t.get(x.ty)) else { return x };
        if self.strict || !is_stop(&x, with, &self.t) {
            return x;
        }
        let how = Use::Other(format!("{name}() must return {}, not None", self.python_name(t)));
        self.or_raise(x, t, &how)
    }

    /// `e.value` of a `StopIteration`: what the generator returned. The calls in the `try` tell its type, or if
    /// there are none all generators of the program together.
    pub fn stop_value(&mut self, e: TExpr, span: Span) -> TExpr {
        let Some([_, with, sending]) = self.d.stop_classes else { return TExpr::error(span) };
        let mut all = self.cxr().ended.last().cloned().unwrap_or_default();
        if all.is_empty() {
            all = self.t.args_of(sending).into_iter().filter_map(|args| args.get(2).copied()).collect();
        }
        // Without the `?`, and all of them.
        let (mut found, mut results): (Vec<Ty>, Vec<Ty>) = (vec![], vec![]);
        for t in all {
            let all = self.concrete(t);
            let t = if let &TyK::Optional(x) = self.t.kind_ref(all) { x } else { all };
            let t = if self.t.open_lit(t) { INT } else { t };
            let nothing = matches!(self.t.kind_ref(t), &TyK::Nom(d, _) if Some(d) == self.d.nothing_class);
            if !nothing && !self.t.has_vars(t) {
                let all = if matches!(self.t.kind_ref(all), TyK::Optional(_)) { self.t.optional(t) } else { t };
                for (list, t) in [(&mut found, t), (&mut results, all)] {
                    if !list.contains(&t) {
                        list.push(t);
                    }
                }
            }
        }
        let t = match found[..] {
            [] => return TExpr::new(TK::None, self.nothing_type(), span),
            [t] => t,
            _ => {
                let (a, b) = (self.show(found[0]), self.show(found[1]));
                self.diag(
                    Diag::error(
                        span,
                        format!("the generators here return values of several types, such as `{a}` and `{b}`: `value` has no type here"),
                        format!("generator di sini mengembalikan nilai dengan beberapa tipe, misalnya `{a}` dan `{b}`: `value` tidak punya tipe di sini"),
                    )
                    .help("write `result = yield from g()` instead, or let them return the same type", "tulis `hasil = yield from g()` sebagai gantinya, atau samakan tipenya"),
                );
                return TExpr::error(span);
            }
        };
        let optional = self.t.optional(t);
        let (s, e) = self.temp("e", e);
        let mut value = TExpr::new(TK::None, optional, span);
        for r in results {
            let class = self.t.mk(TyK::Nom(with, Rc::from([r])));
            let test = TExpr::new(TK::IsInstance(e.clone().boxed(), class), BOOL, span);
            let own = TExpr::new(TK::Downcast(e.clone().boxed()), class, span);
            let Some((i, _)) = self.field(class, "value") else { continue };
            let own = TExpr::new(TK::Field(own.boxed(), i), r, span);
            let own = self.coerce(own, optional, &Why::Value);
            value = TExpr::new(TK::Cond(test.boxed(), own.boxed(), value.boxed()), optional, span);
        }
        block(vec![s], value)
    }

    // ----------------------------------------------------------- iteration

    /// `while (o = next step of g) has an element`
    pub fn gen_walk(&mut self, g: TExpr, elem: Ty, span: Span) -> IterSrc {
        let (s1, g) = self.temp("it", g);
        let ty = self.t.mk(TyK::Step(elem));
        let (s2, o) = self.next_var(ty, span);
        let fetch = st(TS::Assign(o.clone(), TExpr::new(TK::GenStep(g.boxed()), ty, span)), span);
        let cond = block(vec![fetch], not(is_none(o.clone())));
        let elem = TExpr::new(TK::StepValue(o.boxed()), elem, span);
        IterSrc { setup: vec![s1, s2], src: Src::Walk { cond, elem, step: vec![], index: None }, len: None }
    }

    // ----------------------------------------------- generator expressions

    /// The library function takes every element anyway, so a list serves as well as a generator.
    pub fn takes_all(&self, f: FnId, owner: Option<Ty>) -> bool {
        let d = self.d.func(f);
        match owner {
            Some(o) => d.is_std && !matches!(self.t.kind_ref(o), TyK::Nom(..)),
            None => {
                d.module == crate::modules::PRELUDE
                    && matches!(&**d.name(), "sorted" | "reversed")
            }
        }
    }

    /// The library takes lists and sets; as in Python, anything that can be iterated will do.
    pub fn collected(&mut self, x: TExpr, want: Ty) -> TExpr {
        let (make, set, elem) = match self.t.get(want) {
            TyK::List(t) => ("list", false, t),
            TyK::Set(t) => ("set", true, t),
            _ => return x,
        };
        let x = self.plain_tuple(x);
        let t = self.concrete(x.ty);
        let span = x.span;
        if let TyK::Tuple(ts) = self.t.get(t) {
            // `", ".join(("a", "b"))`
            if !self.all_fit(&ts, elem) {
                return x;
            }
            let items = self.tuple_items(x, &ts, elem);
            return if set { self.prelude_call("set", vec![items], span) } else { items };
        }
        if let (TyK::List(e), false) = (self.t.get(t), set) {
            // `shapes.extend(circles)`
            let (e, elem) = (self.concrete(e), self.concrete(elem));
            if e != elem && self.is_class(e) && self.is_class(elem) && self.upcast_path(e, elem) == Some(true) {
                let empty = TExpr::new(TK::ListLit(vec![]), want, span);
                return self.prelude_call("__as_items_of", vec![x, empty], span);
            }
            // `", ".join(Method)` where `class Method(StrEnum)`
            let plain = matches!(self.t.kind_ref(elem), TyK::Int(_) | TyK::Float(_) | TyK::Str) && self.is_plain_enum(e);
            return if plain { self.prelude_call("__plain_items", vec![x], span) } else { x };
        }
        if self.collects(t, set) { self.prelude_call(make, vec![x], span) } else { x }
    }

    /// `d.update(o)`, `d | o`: `o` may be another kind of dict, for `update` also pairs of keys and values.
    pub fn as_dict(&mut self, x: TExpr, pairs: bool) -> TExpr {
        let t = self.concrete(x.ty);
        let span = x.span;
        let other = match self.t.get(t) {
            TyK::List(_) | TyK::Set(_) => pairs,
            TyK::Nom(..) if pairs || self.find_method(t, "items", Some(0)).is_some() => self.collects(t, false),
            _ => false,
        };
        if other { self.prelude_call("dict", vec![x], span) } else { x }
    }

    /// `d.update(o)`, `d | o` with values in `o` that fit into those of `d` but have another type: a copy of `o`
    /// with the type `to`.
    pub fn wider_values(&mut self, x: TExpr, to: Ty) -> TExpr {
        let (TyK::Dict(k, from), TyK::Dict(key_to, v)) = (self.t.get(x.ty), self.t.get(to)) else { return x };
        let into_json = self.is_json(v) && !self.is_json(from) && *self.t.kind_ref(from) != TyK::Error;
        let grows = matches!((self.t.get(from), self.t.get(v)), (TyK::Int(_), TyK::Float(_))) && !self.t.open_lit(from);
        let any_keys = self.is_json(key_to) && !self.is_json(k) && self.can_be_any(k);
        if !into_json && !grows && !any_keys || !any_keys && !self.t.unify(k, key_to) {
            return x;
        }
        let span = x.span;
        let (s, out) = self.temp("out", TExpr::new(TK::DictLit(vec![]), to, span));
        let IterSrc { mut setup, src, .. } = self.dict_walk(x, k, from, "items", span);
        let Src::Walk { cond, elem, step, .. } = src else { return TExpr::error(span) };
        let TK::TupleLit(kv) = elem.kind else { return TExpr::error(span) };
        let [key, value] = <[TExpr; 2]>::try_from(kv).expect("a key and a value");
        let (key, value) = (self.coerce(key, key_to, &Why::Part), self.coerce(value, v, &Why::Part));
        let place = TExpr::new(TK::DictIndex(out.clone().boxed(), key.boxed()), v, span);
        let body = vec![st(TS::Assign(place, value), span)];
        setup.insert(0, s);
        setup.push(st(TS::Loop { cond, body, step }, span));
        block(setup, out)
    }

    /// A value of type `t` can be iterated and is not a list (a set if `set`) already.
    pub fn collects(&mut self, t: Ty, set: bool) -> bool {
        match self.t.get(t) {
            TyK::List(_) => set,
            TyK::Set(_) => !set,
            TyK::Dict(..) | TyK::Str => true,
            TyK::Tuple(ts) => ts.first().is_some_and(|t| ts.iter().all(|u| self.t.zonk(*u) == self.t.zonk(*t))),
            TyK::Nom(..) => ["__iter__", "__next__"].iter().any(|m| self.find_method(t, m, Some(0)).is_some()) || self.counts_up(t),
            _ => false,
        }
    }

    /// `(elt for x in xs ...)`: an anonymous generator that is called at once. The first source is
    /// evaluated here, everything else when the elements are asked for.
    pub fn gen_exp(&mut self, elt: &'a Expr, clauses: &'a [CompClause], want: Option<Ty>, span: Span) -> TExpr {
        let Some(CompClause::For { iter, .. }) = clauses.first() else { return TExpr::error(span) };
        if matches!(iter.kind, ExprKind::AsyncIter(_)) {
            return self.no_async_generator(span);
        }
        let Some(i) = self.iter_any(iter) else { return TExpr::error(span) };
        let IterSrc { setup, src, .. } = self.to_walk(i, iter.span);
        let Src::Walk { cond, elem, step, .. } = src else { return TExpr::error(span) };
        // What depends only on the program's own expressions is evaluated now.
        let (mut own, mut vars, mut args, mut inside) = (vec![], vec![], vec![], vec![]);
        for s in setup {
            match s.kind {
                TS::Let(v, Some(x)) => {
                    own.push(v);
                    if x.is_literal() || own.iter().any(|v| uses_var(&x, *v)) {
                        inside.push(st(TS::Let(v, Some(x)), s.span));
                    } else {
                        vars.push(v);
                        args.push(x);
                    }
                }
                TS::Let(v, None) => {
                    own.push(v);
                    inside.push(s);
                }
                _ => inside.push(s),
            }
        }
        let params = args.iter().map(|a| a.ty).collect();
        let head = Rc::new(GenHead { setup: inside, cond, elem, step, vars });
        let elem = want.and_then(|w| self.iter_elem(w)).filter(|t| self.t.open_var(*t).is_none());
        let elem = elem.unwrap_or_else(|| self.t.fresh());
        let ret = self.iter_type(elem);
        let first = self.lambdas.len() as u32;
        let f = self.closure(LamSrc::Gen { elt, clauses, head }, params, ret, span);
        for v in own {
            self.cx().vars[v.ix()].owner = Some(LamId(first));
        }
        self.check_ready(LamId(first));
        // The element type may still be a literal that is never compared with anything.
        TExpr::new(TK::CallClosure(f.boxed(), args), ret, span)
    }

    /// Body of a generator expression.
    pub fn gen_exp_body(&mut self, elt: &'a Expr, clauses: &'a [CompClause], head: &GenHead, elem: Ty) -> TBlock {
        let Some((CompClause::For { target, iter }, rest)) = clauses.split_first() else { return vec![] };
        for s in &head.setup {
            if let TS::Let(v, _) = s.kind {
                self.flow().set_var(v);
            }
        }
        self.comp_writes(&[elt], clauses);
        let src = Src::Walk { cond: head.cond.clone(), elem: head.elem.clone(), step: head.step.clone(), index: None };
        let i = IterSrc { setup: head.setup.clone(), src, len: None };
        let mut send = |s: &mut Self| {
            let want = s.t.open_var(elem).is_none().then_some(elem);
            let x = s.expr(elt, want);
            let x = s.or_none(x);
            s.yield_value(x, elem, "generator".into(), elt.span)
        };
        self.run_loop(i, target, &mut |s| s.clauses(rest, &mut send), None, iter.span)
    }

    pub fn gen_head_vars(head: &GenHead) -> Vec<VarId> {
        head.vars.clone()
    }
}

fn uses_var(e: &TExpr, v: VarId) -> bool {
    let mut found = false;
    crate::uses::visit_expr(e, &mut |x| found |= matches!(x.kind, TK::Var(w) if w == v), &mut |_| {});
    found
}
