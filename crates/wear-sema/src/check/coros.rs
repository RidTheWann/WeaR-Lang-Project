//! Coroutines: `async def`, `await`, `async for`, and the types `coroutine[T]` and `async_iter[T]`.
//!
//! The body of an `async def` is checked like any other; `wear_sema::generators` makes an object of
//! it that can stop and go on, as it does with generators. `await c` runs the coroutine `c` step by
//! step. Whenever `c` pauses, the function that awaits it pauses as well, up to the loop of
//! `asyncio` that runs the outermost one.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::iter::{IterSrc, Src};
use super::*;
use wear_syntax::ast::Expr;

fn st(kind: TS, span: Span) -> TStmt {
    TStmt { kind, span }
}

impl<'a> Checker<'a> {
    /// What a function without a result gives to those that await it: always none.
    pub fn nothing_type(&mut self) -> Ty {
        match self.d.nothing_class {
            Some(d) => {
                let t = self.t.mk(TyK::Nom(d, Rc::from([])));
                self.t.optional(t)
            }
            None => ERROR,
        }
    }

    pub fn is_nothing(&self, t: Ty) -> bool {
        match self.t.kind_ref(t) {
            TyK::Optional(t) => matches!(self.t.kind_ref(*t), TyK::Nom(d, _) if Some(*d) == self.d.nothing_class),
            _ => false,
        }
    }

    /// The result of a task in a variable that is used for tasks with different results.
    pub fn is_lost(&self, t: Ty) -> bool {
        matches!(self.t.kind_ref(t), TyK::Nom(d, _) if Some(*d) == self.d.lost_class)
    }

    pub fn lost_result(&mut self, span: Span) -> TExpr {
        self.diag(self.about_lost(Diag::error(
            span,
            "the type of this result is not known: the tasks give results of different types",
            "tipe hasil ini tidak diketahui: hasil task-task ini berbeda tipe",
        )));
        TExpr::error(span)
    }

    pub fn about_lost(&self, d: Diag) -> Diag {
        d.help(
            "keep every task in a variable of its own, or give the coroutines to `gather` one by one: `a, b = await asyncio.gather(f(), g())`",
            "simpan setiap task di variabelnya sendiri, atau berikan coroutine satu per satu kepada `gather`: `a, b = await asyncio.gather(f(), g())`",
        )
    }

    /// The type of a call of an `async` function whose body returns a `result`.
    pub fn coro_type(&mut self, result: Ty) -> Ty {
        let result = if matches!(self.t.kind_ref(result), TyK::Unit | TyK::NoneT) { self.nothing_type() } else { result };
        match self.d.coro_class {
            Some(d) => self.t.mk(TyK::Nom(d, Rc::from([result]))),
            None => ERROR,
        }
    }

    pub fn coro_result(&self, t: Ty) -> Option<Ty> {
        match self.t.kind_ref(t) {
            TyK::Nom(d, args) if Some(*d) == self.d.coro_class => args.first().copied(),
            _ => None,
        }
    }

    /// The type of an asynchronous generator.
    pub fn async_type(&mut self, elem: Ty) -> Ty {
        match self.d.async_iter_class {
            Some(d) => self.t.mk(TyK::Nom(d, Rc::from([elem]))),
            None => ERROR,
        }
    }

    pub fn async_elem(&self, t: Ty) -> Option<Ty> {
        match self.t.kind_ref(t) {
            TyK::Nom(d, args) if Some(*d) == self.d.async_iter_class => args.first().copied(),
            _ => None,
        }
    }

    /// The type that `return` needs in a function whose calls have the type `ret`.
    pub fn awaited_ret(&self, ret: Ty) -> Ty {
        let t = self.coro_result(ret).unwrap_or(ERROR);
        if self.is_nothing(t) { UNIT } else { t }
    }

    /// `v` in the place of the result or the element type in `ret`.
    pub fn like_ret(&mut self, ret: Ty, v: Ty) -> Ty {
        if self.iter_elem(ret).is_some() {
            return self.iter_type(v);
        }
        if self.async_elem(ret).is_some() {
            return self.async_type(v);
        }
        if self.coro_result(ret).is_some() { self.coro_type(v) } else { v }
    }

    /// Help where the result of a coroutine was meant and not the coroutine.
    pub fn about_coroutine(&mut self, d: Diag, t: Ty) -> Diag {
        if matches!(self.t.kind_ref(t), &TyK::Func(_, r) if self.coro_result(r).is_some()) {
            return d.help(
                "this is the function itself; its call gives the coroutine: write `f()`",
                "ini fungsinya sendiri; pemanggilannya yang memberi coroutine: tulis `f()`",
            );
        }
        if self.coro_result(t).is_some() {
            return d.help(
                "this is a coroutine, which has not run yet: `await` runs it and gives its result",
                "ini sebuah coroutine yang belum berjalan: `await` (`tunggu`) menjalankannya dan memberi hasilnya",
            );
        }
        if self.async_elem(t).is_some() {
            return d.help(
                "this is an asynchronous generator: `async for x in g` takes its elements",
                "ini generator asinkron: `async for x in g` (`asinkron untuk x dalam g`) mengambil elemennya",
            );
        }
        if self.find_method(t, "__await__", Some(0)).is_some() {
            return d.help("`await` waits for it and gives its result", "`await` (`tunggu`) menunggunya dan memberi hasilnya");
        }
        d
    }

    // --------------------------------------------------------------- await

    pub fn await_expr(&mut self, e: &'a Expr, want: Option<Ty>, span: Span) -> TExpr {
        let hint = want.filter(|w| !self.t.has_vars(*w)).map(|w| self.coro_type(w));
        let x = self.expr(e, hint);
        let x = self.hoped_value(x);
        if !self.frame().ret.is_async && !self.t.has_error(x.ty) {
            self.diag(
                Diag::error(span, "`await` cannot be used in a generator expression", "`await` (`tunggu`) tidak bisa dipakai di dalam ekspresi generator").help(
                    "write a list in square brackets: `[await f(x) for x in xs]`",
                    "tulis list dengan kurung siku: `[tunggu f(x) untuk x dalam xs]`",
                ),
            );
            return TExpr::error(span);
        }
        self.await_value(x, span)
    }

    /// Runs a coroutine, or whatever has the method `__await__`, to its end; the value is its result.
    pub fn await_value(&mut self, x: TExpr, span: Span) -> TExpr {
        let ty = self.concrete(x.ty);
        if self.t.has_error(ty) {
            return TExpr::error(span);
        }
        if matches!(self.t.kind_ref(ty), TyK::Var(_)) {
            self.unknown_type(&x);
            return TExpr::error(span);
        }
        let at = x.span;
        let coro = if self.coro_result(ty).is_some() {
            // Only a coroutine that somebody else has seen may have run before.
            if self.is_fresh(&x) { x } else { self.prelude_call("__unused", vec![x], at) }
        } else if self.find_method(ty, "__await__", Some(0)).is_some() {
            self.method_call_typed(x, "__await__", vec![], at)
        } else if self.find_method(ty, "__await_any", Some(0)).is_some() {
            self.method_call_typed(x, "__await_any", vec![], at)
        } else {
            return self.not_awaitable(ty, at);
        };
        let ty = self.concrete(coro.ty);
        let Some(result) = self.coro_result(ty) else {
            if self.t.has_error(ty) {
                return TExpr::error(span);
            }
            return self.not_awaitable(ty, at);
        };
        if self.not_known_yet(result, span) {
            return TExpr::error(span);
        }
        let part = if let &TyK::List(t) = self.t.kind_ref(result) { t } else { result };
        if self.is_lost(part) && self.cxr().alone != Some(span) && !self.cxr().env.is_std {
            return self.lost_result(span);
        }
        // Other code runs before this function goes on.
        self.after_call();
        let r = TExpr::new(TK::Await(coro.boxed()), result, span);
        if !self.is_nothing(result) {
            return r;
        }
        block(vec![st(TS::Expr(r), span)], TExpr::new(TK::None, NONE_T, span))
    }

    /// What a decorated function gives is known when its wrapper has been checked, which may come later. The code around an
    /// `await` or in an `async for` must not decide it: a `coroutine[int]` cannot become a `coroutine[float]` afterwards.
    fn not_known_yet(&mut self, t: Ty, span: Span) -> bool {
        self.t.has_vars(t) && !self.t.has_error(t) && self.put_off(t, span)
    }

    /// The call of an `async` function.
    fn is_fresh(&self, x: &TExpr) -> bool {
        match &x.kind {
            TK::Call(i, _) | TK::CallMethod(i, _) => match self.insts[i.ix()].kind {
                InstKind::Fn(f) => self.d.func(f).def.is_async,
                _ => false,
            },
            TK::Block(_, x) => self.is_fresh(x),
            _ => false,
        }
    }

    pub(super) fn not_awaitable(&mut self, ty: Ty, span: Span) -> TExpr {
        let shown = if *self.t.kind_ref(ty) == TyK::Unit { "none".into() } else { self.show(ty) };
        let mut d = Diag::error(
            span,
            format!("`await` needs a coroutine, a task or a future, not `{shown}`"),
            format!("`await` (`tunggu`) memerlukan coroutine, task, atau future, bukan `{shown}`"),
        );
        d = match self.t.get(ty) {
            TyK::Func(ps, _) => {
                let call = if ps.is_empty() { "f()" } else { "f(...)" };
                d.help(
                    format!("this is the function itself; call it, only the call gives a coroutine: `{call}`"),
                    format!("ini fungsinya sendiri; panggil dulu, hanya pemanggilannya yang memberi coroutine: `{call}`"),
                )
            }
            TyK::List(t) | TyK::Set(t) if self.coro_result(t).is_some() || self.find_method(t, "__await__", Some(0)).is_some() => d.help(
                "`await asyncio.gather(*xs)` waits for all of them",
                "`tunggu asyncio.gather(*xs)` menunggu semuanya",
            ),
            TyK::Nom(..) if self.async_elem(ty).is_some() => self.about_coroutine(d, ty),
            TyK::Optional(t) if self.coro_result(t).is_some() || self.find_method(t, "__await__", Some(0)).is_some() => d.help(
                "the value may be none: test it with `if x is not none`, or use `x!`",
                "nilainya mungkin kosong: periksa dengan `if x is not none`, atau pakai `x!`",
            ),
            _ => d.help(
                "only the call of an `async def` function has to be awaited; leave `await` out",
                "hanya pemanggilan fungsi `async def` (`asinkron fungsi`) yang perlu ditunggu; hapus `await`",
            ),
        };
        self.diag(d);
        TExpr::error(span)
    }

    /// The statement `f()` where `f` is `async`.
    pub fn never_awaited(&mut self, t: Ty, span: Span) {
        if self.cxr().env.is_std {
            return;
        }
        let (en, id) = if self.async_elem(t).is_some() {
            ("this asynchronous generator does nothing on its own", "generator asinkron ini tidak melakukan apa pun sendirian")
        } else {
            ("this coroutine never runs: `await` is missing", "coroutine ini tidak pernah berjalan: `await` (`tunggu`) terlupa")
        };
        let d = Diag::warning(span, en, id);
        let d = if self.async_elem(t).is_some() {
            self.about_coroutine(d, t)
        } else {
            d.help(
                "write `await` in front of it, or `asyncio.create_task(...)` around it to let it run on the side",
                "tulis `await` (`tunggu`) di depannya, atau bungkus dengan `asyncio.create_task(...)` agar berjalan di latar",
            )
        };
        self.diag(d);
    }

    /// `print(f())` where `f` is `async`.
    pub fn text_of_coroutine(&mut self, span: Span) {
        if self.cxr().env.is_std {
            return;
        }
        self.diag(
            Diag::warning(
                span,
                "this shows the coroutine and not its result: `await` is missing",
                "ini menampilkan coroutine, bukan hasilnya: `await` (`tunggu`) terlupa",
            )
            .help("write `await` in front of it", "tulis `await` (`tunggu`) di depannya"),
        );
    }

    // ----------------------------------------------------------- async for

    /// The iteration of `async for x in e`.
    pub fn async_iter_expr(&mut self, e: &'a Expr) -> Option<IterSrc> {
        let span = e.span;
        let x = self.value(e, None);
        let x = self.hoped_value(x);
        if !self.frame().ret.is_async {
            self.no_async_generator(span);
            return None;
        }
        self.async_iter_value(x)
    }

    /// `(x async for x in xs)`
    pub fn no_async_generator(&mut self, span: Span) -> TExpr {
        self.diag(
            Diag::error(span, "`async for` cannot be used in a generator expression", "`async for` tidak bisa dipakai di dalam ekspresi generator")
                .help("write a list in square brackets: `[x async for x in xs]`", "tulis list dengan kurung siku: `[x asinkron untuk x dalam xs]`"),
        );
        TExpr::error(span)
    }

    fn async_iter_value(&mut self, x: TExpr) -> Option<IterSrc> {
        let span = x.span;
        let ty = self.concrete(x.ty);
        if self.t.has_error(ty) {
            return None;
        }
        if let Some(elem) = self.async_elem(ty) {
            if self.not_known_yet(elem, span) {
                return None;
            }
            return Some(self.async_walk(x, span));
        }
        if self.find_method(ty, "__aiter__", Some(0)).is_some() {
            let it = self.method_call_typed(x, "__aiter__", vec![], span);
            let t = self.concrete(it.ty);
            if self.t.has_error(t) {
                return None;
            }
            if self.async_elem(t).is_some() {
                return self.async_iter_value(it);
            }
            if self.find_method(t, "__anext__", Some(0)).is_some() {
                return self.anext_walk(it, span);
            }
            let shown = self.show(t);
            self.err(
                span,
                format!("`__aiter__` returns `{shown}`, which has no method `async def __anext__(self)`"),
                format!("`__aiter__` mengembalikan `{shown}`, yang tidak punya metode `async def __anext__(self)`"),
            );
            return None;
        }
        let shown = self.show(ty);
        let d = Diag::error(span, format!("`async for` cannot iterate over `{shown}`"), format!("`async for` tidak bisa mengulang `{shown}`"));
        let d = if self.collects(ty, false) || matches!(self.t.kind_ref(ty), TyK::List(_)) || self.iter_elem(ty).is_some() {
            d.help("write `for` without `async`", "tulis `for` (`untuk`) tanpa `async`")
        } else {
            d.help(
                "it needs an asynchronous generator, or an object with `__aiter__` and `async def __anext__`",
                "diperlukan generator asinkron, atau objek dengan `__aiter__` dan `async def __anext__`",
            )
        };
        self.diag(d);
        None
    }

    /// `while true: step = next step of g; if it has ended: break; if there is an element: use it; pause`
    fn async_walk(&mut self, g: TExpr, span: Span) -> IterSrc {
        let shared = !self.is_fresh(&g);
        let (s1, g) = self.temp("it", g);
        let (s2, more) = self.temp("more", boolean(false, span));
        let step = self.t.mk(TyK::Step(BOOL));
        let (s3, now) = self.next_var(step, span);
        let fetch = st(TS::Assign(now.clone(), TExpr::new(TK::GenStep(g.clone().boxed()), step, span)), span);
        let found = TExpr::new(TK::StepValue(now.clone().boxed()), BOOL, span);
        let body = vec![
            fetch,
            st(TS::If(is_none(now), vec![st(TS::Break, span)], vec![]), span),
            st(TS::If(found, vec![st(TS::Assign(more.clone(), boolean(true, span)), span), st(TS::Break, span)], vec![]), span),
            st(TS::Pause, span),
        ];
        let mut run = vec![
            st(TS::Assign(more.clone(), boolean(false, span)), span),
            st(TS::Loop { cond: boolean(true, span), body, step: vec![] }, span),
        ];
        // Two at a time cannot ask the same generator for an element.
        if shared {
            let mut turn = |name| st(TS::Expr(self.method_call_typed(g.clone(), name, vec![], span)), span);
            run.insert(1, turn("__take_turn"));
            run.push(turn("__end_turn"));
        }
        self.after_call();
        let value = self.handed_over(g, span);
        IterSrc { setup: vec![s1, s2, s3], src: Src::Walk { cond: block(run, more), elem: value, step: vec![], index: None }, len: None }
    }

    /// `async for row in rows():` that is left early while `rows` has a `finally` to run: nobody else has the generator, so
    /// it is handed to the event loop, as Python does. Gives the statement that makes the generator and the one for the end.
    pub(super) fn closed_later(&mut self, i: &mut IterSrc) -> Option<(TStmt, TStmt)> {
        let TS::Let(v, Some(x)) = &i.setup.first()?.kind else { return None };
        let (TK::Call(f, _) | TK::CallMethod(f, _)) = &x.kind else { return None };
        let InstKind::Fn(f) = self.insts[f.ix()].kind else { return None };
        let def = &self.d.func(f).def;
        if self.cxr().env.is_std || !def.is_async || !def.body.yields() || !def.body.cleans_up() {
            return None;
        }
        let leave = self.loop_fn("__leave")?;
        let g = TExpr::new(TK::Var(*v), x.ty, x.span);
        let first = i.setup.remove(0);
        let leave = self.call_fns(&[leave], None, &[], vec![CallArg { name: None, value: Av::T(g) }], None, first.span);
        let last = st(TS::Expr(leave), first.span);
        Some((first, last))
    }

    /// An asynchronous generator with a `finally` tells the event loop when it starts and when it has ended:
    /// `__begun(g); try: body finally: __over(g)`. So it is closed even if nobody does that.
    pub(super) fn known_to_loop(&mut self, body: TBlock, def: &ast::FuncDef) -> TBlock {
        let ret = &self.frame().ret;
        let (Some(elem), true) = (ret.gen, ret.is_async) else { return body };
        if self.cxr().env.is_std || !def.body.cleans_up() {
            return body;
        }
        let span = def.name.span;
        let ty = self.async_type(elem);
        let mut tell = |name: &str| {
            let f = self.loop_fn(name)?;
            let own = CallArg { name: None, value: Av::T(TExpr::new(TK::Own, ty, span)) };
            let call = self.call_fns(&[f], None, &[], vec![own], None, span);
            Some(st(TS::Expr(call), span))
        };
        let (Some(first), Some(last)) = (tell("__begun"), tell("__over")) else { return body };
        self.need(Op::Del, ty, span);
        vec![first, st(TS::Try { body, catches: vec![], finally: Some(vec![last]) }, span)]
    }

    /// A function of `asyncio` for the compiler. None: the program does not use `asyncio`, and there is no loop.
    fn loop_fn(&self, name: &str) -> Option<FnId> {
        let mut found = self.d.scopes.iter().filter_map(|s| s.get(name)?.funcs.first().copied());
        found.find(|f| self.d.func(*f).is_std)
    }

    /// The result of a coroutine that has ended, or the current element of an asynchronous generator.
    pub fn handed_over(&mut self, c: TExpr, span: Span) -> TExpr {
        let ty = self.concrete(c.ty);
        let Some(ty) = self.coro_result(ty).or(self.async_elem(ty)) else { return TExpr::error(span) };
        let place = self.t.mk(TyK::Step(ty));
        let place = TExpr::new(TK::Field(c.boxed(), 1), place, span);
        TExpr::new(TK::StepValue(place.boxed()), ty, span)
    }

    /// `__step(x)`, `__unstep(s)`
    pub fn step_or_value(&mut self, x: TExpr, span: Span) -> TExpr {
        let ty = self.concrete(x.ty);
        match self.t.get(ty) {
            TyK::Error => TExpr::error(span),
            TyK::Step(t) => TExpr::new(TK::StepValue(x.boxed()), t, span),
            _ => {
                let step = self.t.mk(TyK::Step(ty));
                TExpr::new(TK::Step(x.boxed()), step, span)
            }
        }
    }

    /// `__each_part(t, f)` where `f` is a function of the library.
    pub fn each_part(&mut self, args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let [CallArg { value: x, .. }, CallArg { value: Av::E(f), .. }] = &args[..] else { return TExpr::error(span) };
        let fs = self.static_entry(f).map(|e| e.funcs.clone()).unwrap_or_default();
        let x = self.av(x, None);
        let ty = self.concrete(x.ty);
        let (TyK::Tuple(ts), false) = (self.t.get(ty), fs.is_empty()) else { return TExpr::error(span) };
        let (set, x) = self.temp("t", x);
        let mut parts = vec![];
        for (i, t) in ts.iter().enumerate() {
            let part = TExpr::new(TK::TupleField(x.clone().boxed(), i as u32), *t, span);
            parts.push(self.call_fns(&fs, None, &[], vec![CallArg { name: None, value: Av::T(part) }], None, span));
        }
        let ty = self.t.mk(TyK::Tuple(parts.iter().map(|p| p.ty).collect()));
        block(vec![set], TExpr::new(TK::TupleLit(parts), ty, span))
    }

    /// Runs a coroutine up to its next pause; the value tells whether it has ended.
    pub fn coro_ended(&mut self, c: TExpr, span: Span) -> TExpr {
        self.after_call();
        let step = self.t.mk(TyK::Step(BOOL));
        is_none(TExpr::new(TK::GenStep(c.boxed()), step, span))
    }

    /// `more = true; try: o = await it.__anext__() except StopAsyncIteration: more = false`
    fn anext_walk(&mut self, it: TExpr, span: Span) -> Option<IterSrc> {
        let (s1, it) = self.temp("it", it);
        let call = self.method_call_typed(it, "__anext__", vec![], span);
        let value = self.await_value(call, span);
        let ty = self.concrete(value.ty);
        if self.t.has_error(ty) {
            return None;
        }
        let ty = if *self.t.kind_ref(ty) == TyK::NoneT { self.nothing_type() } else { ty };
        let value = TExpr { ty, ..value };
        Some(self.stop_walk(s1, value, ty, "StopAsyncIteration", span))
    }

    /// `button.on("click", save)` where `save` is `async`: a call only gives a coroutine, which is dropped.
    pub(super) fn callback_result(&mut self, given: Ty, wanted: Ty, span: Span) {
        if wanted == UNIT && self.coro_result(given).is_some() && !self.cxr().env.is_std {
            self.diag(
                Diag::warning(
                    span,
                    "this function is `async`, but nobody awaits the coroutine that its call gives",
                    "fungsi ini `async` (`asinkron`), tetapi coroutine hasil pemanggilannya tidak pernah ditunggu",
                )
                .help(
                    "start it as a task: `lambda: asyncio.create_task(f())`",
                    "jalankan sebagai task: `lambda: asyncio.create_task(f())`",
                ),
            );
        }
    }
}
