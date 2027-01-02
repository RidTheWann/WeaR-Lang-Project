//! Loops: what can be iterated and how, `for`, comprehensions, unpacking.
//!
//! Built-in forms never create an intermediate list. A source is either a counting loop or a
//! `Walk` made of small pieces, so that `enumerate`, `zip` and the others can be combined freely.

use super::calls::{is_super, Av};
use super::exprs::*;
use super::infer::Why;
use super::spread::Piece;
use super::expected::Raised;
use super::*;
use wear_ir::{BinOp, Builtin};
use wear_syntax::ast::{CompClause, Expr, ExprKind, TypeExpr, TypeExprKind};

#[derive(Clone)]
pub enum Src {
    /// `for var in start..end by step`; `elem` is the value the program sees.
    Range { var: VarId, start: TExpr, end: TExpr, step: i64, elem: TExpr },
    /// `while cond { elem; ...; step }`. `index` counts from 0 if some variable does.
    Walk { cond: TExpr, elem: TExpr, step: TBlock, index: Option<TExpr> },
}

pub struct IterSrc {
    pub setup: TBlock,
    pub src: Src,
    /// Number of elements, if it is known in advance and cheap to tell.
    pub len: Option<TExpr>,
}

/// The condition of a walk calls `__next__`.
fn runs_code(cond: &TExpr) -> bool {
    match &cond.kind {
        TK::And(a, b) => runs_code(a) || runs_code(b),
        TK::Block(..) => true,
        _ => false,
    }
}

fn st(kind: TS, span: Span) -> TStmt {
    TStmt { kind, span }
}

fn plus(a: TExpr, n: i64) -> TExpr {
    let span = a.span;
    match a.kind {
        TK::Int(v) => int_lit(v + n as i128, span),
        _ if n == 0 => a,
        _ if n < 0 => binary(BinOp::Sub, a, int_lit(-(n as i128), span)),
        _ => binary(BinOp::Add, a, int_lit(n as i128, span)),
    }
}

impl<'a> Checker<'a> {
    // -------------------------------------------------------------- sources

    /// The same for a loop that `run_loop` runs: its elements may have different types.
    pub fn iter_any(&mut self, e: &'a Expr) -> Option<IterSrc> {
        self.mixed_loop = true;
        let i = self.iter_expr(e);
        self.mixed_loop = false;
        i
    }

    /// `rows.get(key, ())` whose elements are all that counts
    pub(super) fn note_looped(&mut self, e: &Expr) {
        let ExprKind::Call { callee, args } = &e.kind else { return };
        if let (ExprKind::Attr { name, .. }, [_, d]) = (&callee.kind, &args[..]) {
            let bare = matches!(&d.value.kind, ExprKind::List(xs) | ExprKind::Tuple(xs) if xs.is_empty());
            if bare && &*name.name == "get" && !self.strict && !self.cxr().env.is_std {
                self.looped.insert(d.value.span);
            }
        }
    }

    /// The iteration an expression after `in` stands for.
    pub fn iter_expr(&mut self, e: &'a Expr) -> Option<IterSrc> {
        let span = e.span;
        let mixed = std::mem::take(&mut self.mixed_loop);
        self.note_looped(e);
        if let ExprKind::AsyncIter(e) = &e.kind {
            return self.async_iter_expr(e);
        }
        if let ExprKind::Tuple(xs) = &e.kind {
            // `for x in *a, *b`
            if super::spread::has_star(xs) {
                let x = self.star_list(xs, None, span);
                return self.iter_value(x);
            }
        }
        if let ExprKind::Call { callee, args } = &e.kind {
            if let ExprKind::Attr { obj, name, optional: false } = &callee.kind {
                if args.is_empty() && matches!(&*name.name, "items" | "keys" | "values") && self.static_entry(obj).is_none() && !is_super(obj) {
                    let o = self.value(obj, None);
                    if let TyK::Dict(k, v) = self.kind(o.ty) {
                        return Some(self.dict_walk(o, k, v, &name.name, span));
                    }
                    let x = self.method_call_typed(o, &name.name, vec![], span);
                    return self.iter_value(x);
                }
            }
            if let ExprKind::Name(n) = &callee.kind {
                if let Res::Entry(en) = self.resolve(n) {
                    if en.var.is_none() {
                        if let Some(r) = self.iter_call(&en, args, mixed, span) {
                            return r;
                        }
                        if matches!(&**n, "map" | "filter") {
                            if let Some(x) = self.one_by_one(e) {
                                return self.iter_value(x);
                            }
                        }
                    }
                }
            }
        }
        let x = self.value(e, None);
        self.mixed_loop = mixed;
        let i = self.iter_value(x);
        self.mixed_loop = false;
        i
    }

    /// `range`, `enumerate`, `zip` and `reversed`; `None` when the call is something else.
    fn iter_call(&mut self, en: &Entry, args: &'a [ast::Arg], mixed: bool, span: Span) -> Option<Option<IterSrc>> {
        let plain = args.iter().all(|a| a.name.is_none());
        if args.iter().any(|a| matches!(a.value.kind, ExprKind::Star(_))) {
            return None;
        }
        if en.builtin == Some(Bi::Range) && en.funcs.is_empty() && en.ty.is_none() {
            if !plain || args.is_empty() || args.len() > 3 {
                return None;
            }
            let why = |i: usize| if i == 2 { Why::Step } else { Why::Value };
            let bounds = args.iter().enumerate().map(|(i, a)| self.expr_to(&a.value, INT, &why(i))).collect();
            return Some(Some(self.range_iter(bounds, span)));
        }
        let f = *en.funcs.first()?;
        let decl = self.d.func(f);
        if !decl.is_std || decl.owner != FnOwner::None || decl.module != crate::modules::PRELUDE {
            return None;
        }
        match &**decl.name() {
            "enumerate" => {
                let first = args.first().filter(|a| a.name.is_none())?;
                let start = match args.len() {
                    1 => None,
                    2 if args[1].name.as_ref().is_none_or(|n| &*n.name == "start") => Some(&args[1].value),
                    _ => return None,
                };
                self.mixed_loop = mixed;
                Some(self.enumerate(&first.value, start, span))
            }
            "zip" if plain && !args.is_empty() => {
                let mut parts = vec![];
                for a in args {
                    self.mixed_loop = mixed;
                    match self.iter_expr(&a.value) {
                        Some(i) => parts.push(self.to_walk(i, span)),
                        None => return Some(None),
                    }
                }
                let (mut setup, mut step, mut elems, mut cond) = (vec![], vec![], vec![], None);
                let last_call = parts.iter().rposition(|p| matches!(&p.src, Src::Walk { cond, .. } if runs_code(cond)));
                for (k, p) in parts.into_iter().enumerate() {
                    let Src::Walk { cond: mut c, mut elem, step: s, .. } = p.src else { continue };
                    setup.extend(p.setup);
                    // A later `__next__` can change what this part walks over: take the element first.
                    if last_call.is_some_and(|l| k < l) && !matches!(elem.kind, TK::Var(_)) {
                        let v = self.new_var("elem", elem.ty, span, VarKind::Temp);
                        self.flow().set_var(v);
                        setup.push(st(TS::Let(v, None), span));
                        let slot = TExpr::new(TK::Var(v), elem.ty, span);
                        let take = st(TS::Assign(slot.clone(), std::mem::replace(&mut elem, slot)), span);
                        c = and(c, block(vec![take], boolean(true, span)));
                    }
                    step.extend(s);
                    elems.push(elem);
                    cond = Some(match cond {
                        Some(x) => and(x, c),
                        None => c,
                    });
                }
                let ty = self.t.tuple(elems.iter().map(|e| e.ty).collect());
                let elem = TExpr::new(TK::TupleLit(elems), ty, span);
                let cond = cond.unwrap_or(boolean(false, span));
                Some(Some(IterSrc { setup, src: Src::Walk { cond, elem, step, index: None }, len: None }))
            }
            "reversed" if plain && args.len() == 1 => Some(self.reversed(&args[0].value, span)),
            _ => None,
        }
    }

    pub fn range_iter(&mut self, mut bounds: Vec<TExpr>, span: Span) -> IterSrc {
        let step = if bounds.len() == 3 { bounds.pop() } else { None };
        let end = bounds.pop().unwrap_or(int_lit(0, span));
        let start = bounds.pop().unwrap_or(int_lit(0, span));
        let var = self.new_var("i", INT, span, VarKind::Temp);
        self.flow().set_var(var);
        let elem = TExpr::new(TK::Var(var), INT, span);
        let step = match step.map(|s| (s.kind.clone(), s)) {
            None => 1,
            Some((TK::Int(0), s)) => {
                self.err(s.span, "the step of `range` cannot be 0", "langkah `range` tidak boleh 0");
                1
            }
            Some((TK::Int(v), _)) if v.abs() < 1 << 62 => v as i64,
            Some((_, s)) => return self.range_dynamic(start, end, s, span),
        };
        let mut setup = vec![];
        let mut end = end;
        let mut len = None;
        if step == 1 && matches!(start.kind, TK::Int(0)) {
            let (ss, r) = self.hoist(end, "n");
            setup = ss;
            end = r.clone();
            len = Some(r);
        }
        IterSrc { setup, src: Src::Range { var, start, end, step, elem }, len }
    }

    /// The step is only known at run time: count the iterations first.
    fn range_dynamic(&mut self, start: TExpr, end: TExpr, step: TExpr, span: Span) -> IterSrc {
        let mut setup = vec![];
        let (a, start) = self.hoist(start, "start");
        let (b, end) = self.hoist(end, "end");
        let (c, step) = self.hoist(step, "step");
        setup.extend(a.into_iter().chain(b).chain(c));
        let zero = int_lit(0, span);
        let msg = str_lit("range() arg 3 must not be zero", span);
        let bad = st(TS::Expr(TExpr::new(TK::Stop(Stop::Value, msg.boxed()), NEVER, span)), span);
        setup.push(st(TS::If(binary(BinOp::Eq, step.clone(), zero.clone()), vec![bad], vec![]), span));
        let count = |far: TExpr, near: TExpr, by: TExpr| {
            let steps = binary(BinOp::FloorDiv, plus(binary(BinOp::Sub, far.clone(), near.clone()), -1), by);
            let some = binary(BinOp::Gt, far, near);
            TExpr::new(TK::Cond(some.boxed(), plus(steps, 1).boxed(), int_lit(0, span).boxed()), INT, span)
        };
        let up = count(end.clone(), start.clone(), step.clone());
        let minus = TExpr::new(TK::Unary(wear_ir::UnOp::Neg, step.clone().boxed()), INT, span);
        let down = count(start.clone(), end, minus);
        let positive = binary(BinOp::Gt, step.clone(), zero.clone());
        let n = TExpr::new(TK::Cond(positive.boxed(), up.boxed(), down.boxed()), INT, span);
        let var = self.new_var("k", INT, span, VarKind::Temp);
        self.flow().set_var(var);
        let k = TExpr::new(TK::Var(var), INT, span);
        let elem = binary(BinOp::Add, start, binary(BinOp::Mul, k, step));
        IterSrc { setup, src: Src::Range { var, start: zero, end: n, step: 1, elem }, len: None }
    }

    /// Turns a counting loop into the general form.
    pub fn to_walk(&mut self, i: IterSrc, span: Span) -> IterSrc {
        let Src::Range { var, start, end, step, elem } = i.src else { return i };
        let mut setup = i.setup;
        let from_zero = step == 1 && matches!(start.kind, TK::Int(0));
        setup.push(st(TS::Let(var, Some(start)), span));
        let (ss, end) = self.hoist(end, "end");
        setup.extend(ss);
        let v = TExpr::new(TK::Var(var), INT, span);
        let cond = binary(if step > 0 { BinOp::Lt } else { BinOp::Gt }, v.clone(), end);
        let next = st(TS::OpAssign(v.clone(), BinOp::Add, int_lit(step as i128, span)), span);
        let index = from_zero.then_some(v);
        IterSrc { setup, src: Src::Walk { cond, elem, step: vec![next], index }, len: i.len }
    }

    /// `i = 0; while i < len(xs) { xs[i]; i += 1 }`. The length is read again every time because
    /// the body may change the list.
    fn list_walk(&mut self, x: TExpr, t: Ty, span: Span) -> IterSrc {
        let (s1, xs) = self.temp("xs", x);
        let (s2, i) = self.temp("i", int_lit(0, span));
        let len = builtin(Builtin::ListLen, vec![xs.clone()], INT, span);
        let cond = binary(BinOp::Lt, i.clone(), len.clone());
        let elem = TExpr::new(TK::Index(xs.boxed(), i.clone().boxed(), true), t, span);
        let next = st(TS::OpAssign(i.clone(), BinOp::Add, int_lit(1, span)), span);
        IterSrc { setup: vec![s1, s2], src: Src::Walk { cond, elem, step: vec![next], index: Some(i) }, len: Some(len) }
    }

    pub(super) fn dict_walk(&mut self, d: TExpr, k: Ty, v: Ty, what: &str, span: Span) -> IterSrc {
        let (s1, d) = self.temp("d", d);
        let first = builtin(Builtin::DictNext, vec![d.clone(), int_lit(0, span)], INT, span);
        let (s2, pos) = self.temp("pos", first);
        let cond = binary(BinOp::Ge, pos.clone(), int_lit(0, span));
        let key = builtin(Builtin::DictKeyAt, vec![d.clone(), pos.clone()], k, span);
        let value = builtin(Builtin::DictValueAt, vec![d.clone(), pos.clone()], v, span);
        let elem = match what {
            "keys" => key,
            "values" => value,
            _ => {
                let ty = self.t.tuple(vec![k, v]);
                TExpr::new(TK::TupleLit(vec![key, value]), ty, span)
            }
        };
        let len = builtin(Builtin::DictLen, vec![d.clone()], INT, span);
        let next = builtin(Builtin::DictNext, vec![d, plus(pos.clone(), 1)], INT, span);
        let (s3, same) = self.same_size(&len, "dictionary", span);
        let step = vec![same, st(TS::Assign(pos, next), span)];
        IterSrc { setup: vec![s1, s2, s3], src: Src::Walk { cond, elem, step, index: None }, len: Some(len) }
    }

    /// Entries can move when a dict or set grows: Python's check that the body of the loop did not
    /// add or remove any.
    fn same_size(&mut self, len: &TExpr, what: &str, span: Span) -> (TStmt, TStmt) {
        let (s, n) = self.temp("size", len.clone());
        let msg = str_lit(&format!("{what} changed size during iteration"), span);
        let bad = st(TS::Expr(TExpr::new(TK::Stop(Stop::Runtime, msg.boxed()), NEVER, span)), span);
        (s, st(TS::If(binary(BinOp::Ne, len.clone(), n), vec![bad], vec![]), span))
    }

    /// The iteration over a value.
    pub fn iter_value(&mut self, x: TExpr) -> Option<IterSrc> {
        let x = self.needed(x, Use::Walk);
        let x = self.steps_of(x);
        let span = x.span;
        let walks = self.find_method(x.ty, "__iter__", Some(0)).is_some();
        let x = if walks { x } else { self.plain_tuple(x) };
        let ty = self.concrete(x.ty);
        match self.t.get(ty) {
            TyK::Error => None,
            TyK::List(t) => Some(self.list_walk(x, t, span)),
            TyK::Dict(k, v) => Some(self.dict_walk(x, k, v, "keys", span)),
            TyK::Set(t) => {
                let (s1, s) = self.temp("set", x);
                let first = builtin(Builtin::SetNext, vec![s.clone(), int_lit(0, span)], INT, span);
                let (s2, pos) = self.temp("pos", first);
                let cond = binary(BinOp::Ge, pos.clone(), int_lit(0, span));
                let elem = builtin(Builtin::SetAt, vec![s.clone(), pos.clone()], t, span);
                let len = builtin(Builtin::SetLen, vec![s.clone()], INT, span);
                let next = builtin(Builtin::SetNext, vec![s, plus(pos.clone(), 1)], INT, span);
                let (s3, same) = self.same_size(&len, "Set", span);
                let step = vec![same, st(TS::Assign(pos, next), span)];
                Some(IterSrc { setup: vec![s1, s2, s3], src: Src::Walk { cond, elem, step, index: None }, len: Some(len) })
            }
            TyK::Str => {
                let (s1, s) = self.temp("s", x);
                let (s2, end) = self.temp("end", builtin(Builtin::StrOffEnd, vec![s.clone()], INT, span));
                let (s3, off) = self.temp("off", int_lit(0, span));
                let cond = binary(BinOp::Lt, off.clone(), end);
                let elem = builtin(Builtin::StrOffChar, vec![s.clone(), off.clone()], STR, span);
                let next = builtin(Builtin::StrOffNext, vec![s, off.clone()], INT, span);
                let step = vec![st(TS::Assign(off, next), span)];
                Some(IterSrc { setup: vec![s1, s2, s3], src: Src::Walk { cond, elem, step, index: None }, len: None })
            }
            TyK::Tuple(ts) => {
                let mixed = std::mem::take(&mut self.mixed_loop);
                let mut t = ts[0];
                for u in &ts[1..] {
                    match self.join_types(t, *u) {
                        Some(j) => t = j,
                        None if mixed && ts.len() <= super::mixed::MOST => return self.mixed_walk(x, &ts, span),
                        None => {
                            let shown = self.show(ty);
                            self.err(
                                span,
                                format!("cannot iterate over `{shown}`: its elements have different types"),
                                format!("tidak bisa mengulang `{shown}`: tipe elemennya berbeda-beda"),
                            );
                            return None;
                        }
                    }
                }
                let (s1, tuple) = self.temp("t", x);
                let n = ts.len();
                let fields: Vec<TExpr> = (0..n)
                    .map(|i| {
                        let f = TExpr::new(TK::TupleField(tuple.clone().boxed(), i as u32), ts[i], span);
                        self.coerce(f, t, &Why::Part)
                    })
                    .collect();
                if n > 16 {
                    let list = self.t.list(t);
                    let mut r = self.list_walk(TExpr::new(TK::ListLit(fields), list, span), t, span);
                    r.setup.insert(0, s1);
                    return Some(r);
                }
                let var = self.new_var("i", INT, span, VarKind::Temp);
                self.flow().set_var(var);
                let i = TExpr::new(TK::Var(var), INT, span);
                let mut elem: Option<TExpr> = None;
                for (k, f) in fields.into_iter().enumerate().rev() {
                    elem = Some(match elem {
                        None => f,
                        Some(rest) => {
                            let test = binary(BinOp::Eq, i.clone(), int_lit(k as i128, span));
                            TExpr::new(TK::Cond(test.boxed(), f.boxed(), rest.boxed()), t, span)
                        }
                    });
                }
                let (start, end) = (int_lit(0, span), int_lit(n as i128, span));
                let elem = elem.unwrap_or(TExpr::error(span));
                Some(IterSrc { setup: vec![s1], src: Src::Range { var, start, end: end.clone(), step: 1, elem }, len: Some(end) })
            }
            TyK::Nom(..) if self.iter_elem(ty).is_some() => {
                let elem = self.iter_elem(ty)?;
                Some(self.gen_walk(x, elem, span))
            }
            _ if self.is_json(ty) && self.holds_steps() => {
                let steps = self.method_call_typed(x, "__walk", vec![], span);
                self.iter_value(steps)
            }
            k => {
                // An object that is its own iterator may start again in `__iter__`.
                if self.find_method(ty, "__iter__", Some(0)).is_some() {
                    let it = self.method_call_typed(x, "__iter__", vec![], span);
                    let t = self.concrete(it.ty);
                    if self.t.has_error(t) {
                        return None;
                    }
                    if self.iter_elem(t).is_some() {
                        return self.iter_value(it);
                    }
                    if self.find_method(t, "__next__", Some(0)).is_some() {
                        return self.next_walk(it, span);
                    }
                    if !matches!(self.t.kind_ref(t), TyK::Nom(..)) {
                        return self.iter_value(it);
                    }
                    let shown = self.show(t);
                    self.err(
                        span,
                        format!("`__iter__` returns `{shown}`, which has no method `__next__(self)`"),
                        format!("`__iter__` mengembalikan `{shown}`, yang tidak punya metode `__next__(self)`"),
                    );
                    return None;
                }
                if self.find_method(ty, "__next__", Some(0)).is_some() {
                    return self.next_walk(x, span);
                }
                if self.counts_up(ty) {
                    let items = self.prelude_call("__each_index", vec![x], span);
                    return self.iter_value(items);
                }
                if matches!(k, TyK::Var(_)) {
                    self.unknown_type(&x);
                    return None;
                }
                let shown = self.show(ty);
                let mut d = Diag::error(
                    span,
                    format!("cannot iterate over a value of type `{shown}`"),
                    format!("nilai bertipe `{shown}` tidak bisa diulang"),
                );
                d = match k {
                    TyK::Nom(..) if self.coro_result(ty).is_some() || self.async_elem(ty).is_some() => self.about_coroutine(d, ty),
                    TyK::Nom(..) if self.find_method(ty, "__aiter__", Some(0)).is_some() => {
                        d.help("write `async for`", "tulis `async for` (`asinkron untuk`)")
                    }
                    TyK::Nom(..) if self.find_method(ty, "__await__", Some(0)).is_some() => self.about_coroutine(d, ty),
                    TyK::Int(_) => d.help("use `range(n)` to count", "gunakan `range(n)` untuk menghitung"),
                    TyK::Optional(_) => d.help(
                        "the value may be none: test it first, or use `x ?? []`",
                        "nilainya mungkin kosong: periksa dulu, atau pakai `x ?? []`",
                    ),
                    TyK::Nom(..) => d.help(
                        "define `__iter__(self)`, or `__next__(self) -> T?` that returns none at the end",
                        "definisikan `__iter__(self)`, atau `__next__(self) -> T?` yang mengembalikan none di akhir",
                    ),
                    TyK::Func(ps, r) if ps.is_empty() && self.iter_elem(r).is_some() => d.help(
                        "call it: only `f()` makes the generator of `f`",
                        "panggil fungsinya: hanya `f()` yang membuat generator dari `f`",
                    ),
                    _ => d,
                };
                let text = format!("'{}' object is not iterable", self.python_name(ty));
                let stop = self.mistake(Raised::Type, false, text, d, span);
                if matches!(stop.kind, TK::Error) {
                    return None;
                }
                let texts = self.t.list(STR);
                self.iter_value(block(vec![st(TS::Expr(stop), span)], TExpr::new(TK::ListLit(vec![]), texts, span)))
            }
        }
    }

    /// A class without `__iter__` whose `__getitem__` takes a number is asked for the elements 0, 1, 2, ... until
    /// it raises an IndexError.
    pub(super) fn counts_up(&mut self, ty: Ty) -> bool {
        let Some((f, _)) = self.find_method(ty, "__getitem__", Some(1)) else { return false };
        let decl = self.d.func(f);
        let key = decl.params().last().and_then(|p| p.ty.as_ref());
        let is_int = |t: &TypeExpr| matches!(&t.kind, TypeExprKind::Name { path, .. } if matches!(&*path[path.len() - 1].name, "int" | "bulat"));
        !decl.is_std && !decl.is_static && key.is_none_or(is_int)
    }

    /// The variable for the elements of an iterator. Declared without a value, so that it keeps each
    /// element until the next one is there.
    pub(super) fn next_var(&mut self, ty: Ty, span: Span) -> (TStmt, TExpr) {
        let v = self.new_var("next", ty, span, VarKind::Temp);
        self.flow().set_var(v);
        (st(TS::Let(v, None), span), TExpr::new(TK::Var(v), ty, span))
    }

    /// `def __next__(self) -> T` with StopIteration at the end: T may be `int?`, so none is an element.
    pub(super) fn only_stops(&mut self, ty: Ty) -> bool {
        let Some((f, _)) = self.find_method(ty, "__next__", Some(0)) else { return false };
        let def = self.d.func(f).def;
        def.ret.as_ref().is_some_and(|t| !matches!(t.kind, TypeExprKind::Optional(_))) && scan::stops(&def.body)
    }

    /// `while (o = it.__next__()) is not none`
    fn next_walk(&mut self, it: TExpr, span: Span) -> Option<IterSrc> {
        let only_stops = self.only_stops(it.ty);
        let (s1, it) = self.temp("it", it);
        let call = self.method_call_typed(it, "__next__", vec![], span);
        let ty = self.concrete(call.ty);
        let optional = match self.t.get(ty) {
            TyK::Optional(t) if !only_stops => Some(t),
            _ => None,
        };
        let Some(t) = optional else {
            if self.t.has_error(ty) {
                return None;
            }
            // A method that it calls may raise the error, or there is no end at all.
            if ty != UNIT {
                return Some(self.stop_walk(s1, call, ty, "StopIteration", span));
            }
            let shown = self.show(ty);
            self.diag(
                Diag::error(
                    span,
                    format!("`__next__` must return an optional that is none at the end, not `{shown}`"),
                    format!("`__next__` harus mengembalikan opsional yang kosong di akhir, bukan `{shown}`"),
                )
                .help(
                    format!("write `-> {shown}?` and `return none` at the end, or `raise StopIteration` there"),
                    format!("tulis `-> {shown}?` dan `return none` di akhir, atau `raise StopIteration` di sana"),
                ),
            );
            return None;
        };
        let (s2, o) = self.next_var(ty, span);
        let fetch = st(TS::Assign(o.clone(), call), span);
        let cond = block(vec![fetch], not(is_none(o.clone())));
        let elem = unwrap(o, t, false);
        Some(IterSrc { setup: vec![s1, s2], src: Src::Walk { cond, elem, step: vec![], index: None }, len: None })
    }

    /// The same for a `__next__` that raises StopIteration at the end:
    /// `more = true; try: o = it.__next__() except StopIteration: more = false`
    pub(super) fn stop_walk(&mut self, first: TStmt, call: TExpr, ty: Ty, stop: &str, span: Span) -> IterSrc {
        let (s2, more) = self.temp("more", boolean(true, span));
        let (s3, elem) = self.next_var(ty, span);
        let end = match self.d.scopes[0].get(stop).and_then(|e| e.ty) {
            Some(d) => self.t.mk(TyK::Nom(d, Rc::from([]))),
            None => ERROR,
        };
        let stop = vec![st(TS::Assign(more.clone(), boolean(false, span)), span)];
        let catches = vec![TCatch { class: end, var: None, body: stop }];
        let fetch = st(TS::Try { body: vec![st(TS::Assign(elem.clone(), call), span)], catches, finally: None }, span);
        let cond = block(vec![fetch], more);
        let setup = vec![first, s2, s3];
        IterSrc { setup, src: Src::Walk { cond, elem, step: vec![], index: None }, len: None }
    }

    fn enumerate(&mut self, e: &'a Expr, start: Option<&'a Expr>, span: Span) -> Option<IterSrc> {
        let inner = self.iter_expr(e)?;
        let IterSrc { mut setup, src, len } = self.to_walk(inner, span);
        let Src::Walk { cond, elem, mut step, index } = src else { return None };
        let first = match start {
            Some(s) => self.expr_to(s, INT, &Why::Value),
            None => int_lit(0, span),
        };
        let n = match (&first.kind, index.clone()) {
            (TK::Int(0), Some(i)) => i,
            _ => {
                let (s, n) = self.temp("n", first);
                setup.push(s);
                step.push(st(TS::OpAssign(n.clone(), BinOp::Add, int_lit(1, span)), span));
                n
            }
        };
        let ty = self.t.tuple(vec![INT, elem.ty]);
        let elem = TExpr::new(TK::TupleLit(vec![n, elem]), ty, span);
        Some(IterSrc { setup, src: Src::Walk { cond, elem, step, index }, len })
    }

    fn reversed(&mut self, e: &'a Expr, span: Span) -> Option<IterSrc> {
        let is_range = match &e.kind {
            ExprKind::Call { callee, args } => matches!(&callee.kind, ExprKind::Name(n)
                if args.iter().all(|a| a.name.is_none())
                    && matches!(self.resolve(n), Res::Entry(en) if en.builtin == Some(Bi::Range) && en.var.is_none() && en.funcs.is_empty())),
            _ => false,
        };
        if is_range {
            let IterSrc { mut setup, src, .. } = self.iter_expr(e)?;
            let Src::Range { var, start, end, step, elem } = src else { return None };
            if let TK::Var(_) = elem.kind {
                // Last element: start + ((end - start -+ 1) div step) * step.
                let (s1, start) = self.hoist(start, "start");
                let (s2, end) = self.hoist(end, "end");
                setup.extend(s1.into_iter().chain(s2));
                let last = if step == 1 {
                    plus(end, -1)
                } else {
                    let room = plus(binary(BinOp::Sub, end, start.clone()), if step > 0 { -1 } else { 1 });
                    let by = int_lit(step as i128, span);
                    let steps = binary(BinOp::FloorDiv, room, by.clone());
                    binary(BinOp::Add, start.clone(), binary(BinOp::Mul, steps, by))
                };
                let end = plus(start, -step);
                return Some(IterSrc { setup, src: Src::Range { var, start: last, end, step: -step, elem }, len: None });
            }
        }
        let x = self.value(e, None);
        let ty = self.concrete(x.ty);
        let (x, t) = match self.t.get(ty) {
            TyK::List(t) => (x, t),
            TyK::Error => return None,
            _ => {
                let r = self.prelude_call("reversed", vec![x], span);
                return self.iter_value(r);
            }
        };
        let (s1, xs) = self.temp("xs", x);
        let len = builtin(Builtin::ListLen, vec![xs.clone()], INT, span);
        let (s2, i) = self.temp("i", plus(len.clone(), -1));
        let inside = and(binary(BinOp::Ge, i.clone(), int_lit(0, span)), binary(BinOp::Lt, i.clone(), len.clone()));
        let elem = TExpr::new(TK::Index(xs.boxed(), i.clone().boxed(), true), t, span);
        let next = st(TS::OpAssign(i, BinOp::Sub, int_lit(1, span)), span);
        Some(IterSrc { setup: vec![s1, s2], src: Src::Walk { cond: inside, elem, step: vec![next], index: None }, len: Some(len) })
    }

    // --------------------------------------------------------------- loops

    /// Forgets what the body of a loop may change: at its start nothing of that is known in the
    /// second round.
    pub fn enter_loop(&mut self, w: &Writes) {
        for n in &w.dels {
            self.forget_value(n);
        }
        if self.cxr().flow.narrow.is_empty() && self.cxr().flow.doubts.is_empty() {
            return;
        }
        let (mut narrow, mut doubts) = (std::mem::take(&mut self.flow().narrow), std::mem::take(&mut self.flow().doubts));
        for list in [&mut narrow, &mut doubts] {
            list.retain(|(p, _)| {
                let name = match p.root {
                    Root::Var(v) => &self.cxr().vars[v.ix()].name,
                    Root::Glob(g) => &self.d.globals[g.ix()].name,
                };
                !w.names.contains_key(name)
            });
            if w.fields {
                list.retain(|(p, _)| !self.assigns_part(p, w));
            }
        }
        self.flow().narrow = narrow;
        self.flow().doubts = doubts;
        if w.fields {
            self.doubt_unless(|_, p| p.is_own());
            self.after_call();
        }
    }

    /// The same for a loop whose rounds may keep some of it: `while n.left is not none: n = n.left`
    /// never makes `n` none. If the end of a round shows something else, the function is checked
    /// again without it.
    pub fn start_loop(&mut self, w: &Writes, span: Span) -> LoopCx {
        let c = self.cxr();
        let at = self.own_place(span);
        let kept: Vec<(Path, Ty)> = c
            .flow
            .narrow
            .iter()
            .filter(|(p, _)| {
                let Root::Var(v) = p.root else { return false };
                let name = &c.vars[v.ix()].name;
                p.fields.is_empty()
                    && w.names.contains_key(name)
                    && !c.writes().in_closures.contains(name)
                    && !c.promos.loops.contains(&(at, name.clone()))
            })
            .cloned()
            .collect();
        self.enter_loop(w);
        self.flow().narrow.extend(kept.iter().cloned());
        LoopCx { kept, span, ..Default::default() }
    }

    /// The innermost loop goes on with its next round here.
    pub fn next_round_of_loop(&mut self) {
        let c = self.cxr();
        let Some(l) = c.loops.last().filter(|l| !c.flow.dead && !l.kept.is_empty()) else { return };
        let (span, kept, now) = (l.span, l.kept.clone(), c.flow.narrow.clone());
        for (p, ty) in kept {
            let Root::Var(v) = p.root else { continue };
            let ty = self.t.zonk(ty);
            if !now.iter().any(|(q, t)| *q == p && self.t.zonk(*t) == ty) {
                let name = self.cxr().vars[v.ix()].name.clone();
                let at = self.own_place(span);
                self.cx().promos.loops.insert((at, name));
            }
        }
    }

    /// Runs `body` for every element, bound to `target`.
    pub fn run_loop(
        &mut self,
        i: IterSrc,
        target: &'a Expr,
        body: &mut dyn FnMut(&mut Self) -> TBlock,
        orelse: Option<&'a ast::Block>,
        span: Span,
    ) -> TBlock {
        // An object that is iterated ends with the loop, also in the middle of a function.
        let walks = matches!(i.src, Src::Walk { .. });
        let mut out = i.setup;
        self.frame().scopes.push(HashMap::default());
        let head = self.cxr().flow.clone();
        let own = std::mem::take(&mut self.cx().next_loop);
        self.push_loop(own, orelse.is_some(), span);
        match i.src {
            Src::Range { var, start, end, step, elem } => {
                let mut b = vec![];
                let mut var = var;
                match (&target.kind, &elem.kind) {
                    (ExprKind::Name(n), TK::Var(v)) if *v == var => {
                        var = self.declare(n, INT, target.span, VarKind::Block);
                        self.note_counter(var, &start, step);
                        self.flow().set_var(var);
                    }
                    _ => self.bind_target(target, elem, &mut b),
                }
                b.extend(body(self));
                out.push(st(TS::ForRange { var, start, end, step, body: b }, span));
            }
            Src::Walk { cond, elem, step, .. } => {
                let b = match self.mixed_body(target, &elem, body, span) {
                    Some(b) => b,
                    None if self.is_idle(elem.ty, self.trace(), self.cur, span) => {
                        let text = str_lit("an element of unknown type", span);
                        vec![st(TS::Expr(builtin(Builtin::Panic, vec![text], NEVER, span)), span)]
                    }
                    None => {
                        let mut b = vec![];
                        self.bind_target(target, elem, &mut b);
                        b.extend(body(self));
                        b
                    }
                };
                out.push(st(TS::Loop { cond, body: b, step }, span));
            }
        }
        self.next_round_of_loop();
        self.frame().scopes.pop();
        let mut l = self.cx().loops.pop().unwrap_or_default();
        let end = std::mem::replace(&mut self.cx().flow, head);
        if l.sure {
            let end = std::mem::take(&mut l.nexts).into_iter().fold(end, |a, b| a.join(b));
            if end.dead && l.breaks.is_empty() {
                // The end of the loop is never reached; the generated code has to show it, too.
                out.push(st(TS::Loop { cond: boolean(true, span), body: vec![], step: vec![] }, span));
                self.flow().dead = true;
            } else {
                self.flow().gain(end);
            }
        }
        let out = self.end_loop(l, orelse, out, span);
        if walks { vec![st(TS::Block(out), span)] } else { out }
    }

    /// Declares the variables of a loop or `var a, b = ...` and gives them their values.
    pub fn bind_target(&mut self, target: &'a Expr, value: TExpr, out: &mut TBlock) {
        let bind = |s: &mut Self, n: &Name, span: Span, value: TExpr, out: &mut TBlock| {
            let v = s.declare(n, value.ty, span, VarKind::Block);
            s.flow().set_var(v);
            out.push(st(TS::Let(v, Some(value)), span));
        };
        self.unpack(target, value, out, &mut |s, t, value, out| match &t.kind {
            ExprKind::Name(n) => bind(s, n, t.span, value, out),
            _ => s.err(t.span, "only names are possible here", "di sini hanya boleh nama"),
        });
    }

    /// Splits a value over the parts of a target and hands each part to `leaf`.
    #[allow(clippy::type_complexity)]
    pub fn unpack(
        &mut self,
        target: &'a Expr,
        value: TExpr,
        out: &mut TBlock,
        leaf: &mut dyn FnMut(&mut Self, &'a Expr, TExpr, &mut TBlock),
    ) {
        let (ExprKind::Tuple(ts) | ExprKind::List(ts)) = &target.kind else {
            match &target.kind {
                ExprKind::Star(t) => self.unpack(t, value, out, leaf),
                _ => leaf(self, target, value, out),
            }
            return;
        };
        let value = self.needed(value, Use::Unpack);
        let span = value.span;
        let ty = self.concrete(value.ty);
        let star = ts.iter().position(|t| matches!(t.kind, ExprKind::Star(_)));
        // Names after the one that takes the rest, and the number of values they all need.
        let after = star.map_or(0, |s| ts.len() - s - 1);
        let least = ts.len() - usize::from(star.is_some());
        let count_error = |found: usize| {
            let n = ts.len();
            if star.is_some() {
                return Diag::error(
                    target.span,
                    format!("at least {least} values are needed on the right, but there {} {found}", if found == 1 { "is" } else { "are" }),
                    format!("di kanan diperlukan paling sedikit {least} nilai, tetapi hanya ada {found}"),
                );
            }
            let values = if found == 1 { "" } else { "s" };
            Diag::error(
                target.span,
                format!("{n} names on the left, but {found} value{values} on the right"),
                format!("{n} nama di kiri, tetapi {found} nilai di kanan"),
            )
        };
        // `try: a, b = (1, 2, 3)` with `except ValueError`; `types`: those of the values.
        let wrong_count = |s: &mut Self, types: Vec<Ty>, out: &mut TBlock, leaf: &mut dyn FnMut(&mut Self, &'a Expr, TExpr, &mut TBlock)| {
            let (n, found) = (ts.len(), types.len());
            let d = count_error(found);
            if star.is_some() {
                s.diag(d);
                return ts.iter().for_each(|t| s.unpack(t, TExpr::error(span), out, leaf));
            }
            let text = if found > n {
                format!("too many values to unpack (expected {n})")
            } else {
                format!("not enough values to unpack (expected {n}, got {found})")
            };
            let x = s.mistake(Raised::Value, false, text, d, target.span);
            let raises = !matches!(x.kind, TK::Error);
            if raises {
                out.push(st(TS::Expr(x), span));
            }
            for (i, t) in ts.iter().enumerate() {
                let ty = types.get(i).or(types.last()).copied().unwrap_or(INT);
                let never = if raises { TExpr::new(TK::Zero, ty, span) } else { TExpr::error(span) };
                s.unpack(t, never, out, leaf);
            }
        };
        let wrong = |found: usize| if star.is_some() { found < least } else { found != least };
        let fail = |s: &mut Self, out: &mut TBlock, leaf: &mut dyn FnMut(&mut Self, &'a Expr, TExpr, &mut TBlock)| {
            for t in ts {
                s.unpack(t, TExpr::error(span), out, leaf);
            }
        };
        match self.t.get(ty) {
            TyK::Tuple(fields) => {
                if wrong(fields.len()) {
                    return wrong_count(self, fields.to_vec(), out, leaf);
                }
                let mut parts: Vec<TExpr> = match value.kind {
                    TK::TupleLit(parts) => parts,
                    _ => {
                        let (s, r) = self.temp("t", value);
                        out.push(s);
                        let field = |(i, t): (usize, &Ty)| TExpr::new(TK::TupleField(r.clone().boxed(), i as u32), *t, span);
                        fields.iter().enumerate().map(field).collect()
                    }
                };
                let mut names: Vec<&'a Expr> = ts.iter().collect();
                if let Some(s) = star {
                    let last = parts.split_off(parts.len() - after);
                    let rest = parts.split_off(s);
                    let ignored = matches!(&ts[s].kind, ExprKind::Star(n) if matches!(&n.kind, ExprKind::Name(n) if &**n == "_"));
                    let types: Vec<Ty> = rest.iter().map(|x| x.ty).collect();
                    if ignored && types.len() > 1 && self.part_type(&types).is_none() {
                        // `a, *_ = t`: nobody asks for these, so their types may differ.
                        out.extend(rest.into_iter().filter(|x| !x.is_simple()).map(|x| st(TS::Expr(x), span)));
                        names.remove(s);
                    } else {
                        let rest = rest.into_iter().map(|p| Piece::One(Av::T(p))).collect();
                        parts.push(self.pack(rest, None, target.span));
                    }
                    parts.extend(last);
                }
                for (t, p) in names.into_iter().zip(parts) {
                    self.unpack(t, p, out, leaf);
                }
            }
            TyK::List(t) => {
                if let TK::ListLit(items) = &value.kind {
                    if wrong(items.len()) {
                        let types = items.iter().map(|x| x.ty).collect();
                        return wrong_count(self, types, out, leaf);
                    }
                }
                let (s, r) = self.temp("xs", value);
                out.push(s);
                out.extend(self.unpack_check(&r, least, star.is_some(), span));
                // All elements first: storing one of them can run code that changes the list.
                let mut parts = vec![];
                for i in 0..ts.len() {
                    let x = if star == Some(i) {
                        self.middle(&r, i, after, span)
                    } else {
                        let from_end = star.is_some_and(|s| i > s);
                        let at = if from_end { self.from_end(&r, ts.len() - i, span) } else { int_lit(i as i128, span) };
                        TExpr::new(TK::Index(r.clone().boxed(), at.boxed(), true), t, span)
                    };
                    let (s, x) = self.temp("v", x);
                    out.push(s);
                    parts.push(x);
                }
                for (t, p) in ts.iter().zip(parts) {
                    self.unpack(t, p, out, leaf);
                }
            }
            // With a star every element is needed.
            k if matches!(k, TyK::Str | TyK::Set(_) | TyK::Dict(..)) || (star.is_some() && self.collects(ty, false)) => {
                let Some(mut i) = self.iter_value(value) else { return fail(self, out, leaf) };
                let xs = self.collect_list(&mut i, span);
                self.unpack(target, xs, out, leaf);
            }
            TyK::Error => fail(self, out, leaf),
            // `x, y = point` of a `NamedTuple`
            TyK::Nom(..) if self.is_named_tuple(ty) => {
                let value = self.plain_tuple(value);
                self.unpack(target, value, out, leaf);
            }
            k => {
                if self.collects(ty, false) && !matches!(value.kind, TK::Error) {
                    // An endless generator must not run on: one element too many is enough to know.
                    let n = int_lit(ts.len() as i128 + 1, span);
                    let value = self.prelude_call("__first", vec![value, n], span);
                    return self.unpack(target, value, out, leaf);
                }
                if matches!(k, TyK::Var(_)) {
                    self.unknown_type(&value);
                } else {
                    let shown = self.show(ty);
                    let d = Diag::error(
                        span,
                        format!("cannot unpack a value of type `{shown}` into {} names", ts.len()),
                        format!("nilai bertipe `{shown}` tidak bisa dibagi ke {} nama", ts.len()),
                    );
                    self.diag(if matches!(k, TyK::Optional(_)) {
                        d.help(
                            "the value may be none: test it with `if x is not none`, or use `x!`",
                            "nilainya mungkin kosong: periksa dengan `if x is not none`, atau pakai `x!`",
                        )
                    } else {
                        d
                    });
                }
                fail(self, out, leaf)
            }
        }
    }

    pub fn for_stmt(
        &mut self,
        target: &'a Expr,
        iter: &'a Expr,
        body: &'a ast::Block,
        orelse: Option<&'a ast::Block>,
        span: Span,
    ) -> TBlock {
        let mut src = self.iter_any(iter);
        let left = src.as_mut().filter(|_| matches!(iter.kind, ExprKind::AsyncIter(_))).and_then(|i| self.closed_later(i));
        let w = self.cxr().writes_in(body);
        let sure = self.never_empty(iter);
        self.cx().next_loop = LoopCx { sure, ..self.start_loop(&w, span) };
        match src {
            Some(i) => {
                let out = self.run_loop(i, target, &mut |s| s.block(body), orelse, span);
                match left {
                    Some((first, last)) => vec![first, st(TS::Try { body: out, catches: vec![], finally: Some(vec![last]) }, span)],
                    None => out,
                }
            }
            None => {
                // Look for more mistakes with loop variables of unknown type.
                self.frame().scopes.push(HashMap::default());
                let own = std::mem::take(&mut self.cx().next_loop);
                self.cx().loops.push(own);
                let mut out = vec![];
                self.bind_target(target, TExpr::error(iter.span), &mut out);
                self.block(body);
                self.cx().loops.pop();
                self.frame().scopes.pop();
                self.flow().dead = false;
                if let Some(b) = orelse {
                    self.block(b);
                }
                vec![]
            }
        }
    }

    /// The program shows that there is at least one element.
    fn never_empty(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::List(xs) | ExprKind::Tuple(xs) | ExprKind::Set(xs) => xs.iter().any(|x| !matches!(x.kind, ExprKind::Star(_))),
            ExprKind::Dict(kvs) => kvs.iter().any(|kv| kv.0.is_some()),
            ExprKind::Str(s) => !s.is_empty(),
            ExprKind::Call { callee, args } => {
                let ExprKind::Name(n) = &callee.kind else { return false };
                let Some(first) = args.first().filter(|a| a.name.is_none()) else { return false };
                // The name of the function itself: `rentang` is `range`.
                let name = match self.resolve(n) {
                    Res::Entry(e) if e.builtin == Some(Bi::Range) => "range",
                    Res::Entry(e) => match e.funcs.first().map(|f| self.d.func(*f)) {
                        Some(f) if f.is_std => f.name(),
                        _ => return false,
                    },
                    _ => return false,
                };
                let int = |i: usize| args.get(i).and_then(|a| self.fixed_int(&a.value));
                match (name, args.len()) {
                    ("range", 1) => int(0).is_some_and(|n| n > 0),
                    ("range", 2) => int(0).zip(int(1)).is_some_and(|(a, b)| a < b),
                    ("range", 3) => int(0).zip(int(1)).zip(int(2)).is_some_and(|((a, b), s)| if s > 0 { a < b } else { a > b }),
                    ("enumerate" | "reversed" | "sorted" | "list", _) => self.never_empty(&first.value),
                    ("zip", _) => args.iter().all(|a| self.never_empty(&a.value)),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// A number that is known when the program is compiled, also behind a name that never changes.
    pub(super) fn fixed_int(&self, e: &Expr) -> Option<i64> {
        match &e.kind {
            ExprKind::Int(n) => i64::try_from(*n).ok(),
            ExprKind::Unary(ast::UnOp::Neg, a) => self.fixed_int(a)?.checked_neg(),
            ExprKind::Binary(op, a, b) => {
                let (a, b) = (self.fixed_int(a)?, self.fixed_int(b)?);
                match op {
                    ast::BinOp::Add => a.checked_add(b),
                    ast::BinOp::Sub => a.checked_sub(b),
                    ast::BinOp::Mul => a.checked_mul(b),
                    _ => None,
                }
            }
            ExprKind::Name(n) => {
                let c = self.cxr();
                if let Some(v) = c.fixed.get(n) {
                    return Some(*v);
                }
                match self.resolve(n) {
                    Res::Entry(e) => self.fixed_globals.get(&e.var?).copied(),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Remembers `n = 100`.
    pub fn note_fixed(&mut self, target: &Expr, value: &Expr) {
        let ExprKind::Name(n) = &target.kind else { return };
        let Some(v) = self.fixed_int(value) else { return };
        let global = match self.at_module_top().then(|| self.resolve(n)) {
            None => None,
            Some(Res::Entry(Entry { var: Some(g), .. })) if !self.d.globals[g.ix()].assigned_in_funcs => Some(g),
            Some(_) => return,
        };
        // Only now: to know what the code of a module writes, all its functions have to be read.
        if self.cxr().writes().names.get(n) != Some(&1) {
            return;
        }
        match global {
            Some(g) => self.fixed_globals.insert(g, v),
            None => self.cx().fixed.insert(*n, v),
        };
    }

    // ------------------------------------------------------- comprehensions

    /// The nested loops of a comprehension around `inner`.
    pub fn clauses(&mut self, clauses: &'a [CompClause], inner: &mut dyn FnMut(&mut Self) -> TBlock) -> TBlock {
        let Some((first, rest)) = clauses.split_first() else { return inner(self) };
        match first {
            CompClause::For { target, iter } => match self.iter_any(iter) {
                Some(i) => self.run_loop(i, target, &mut |s| s.clauses(rest, inner), None, iter.span),
                None => {
                    self.frame().scopes.push(HashMap::default());
                    let mut out = vec![];
                    self.bind_target(target, TExpr::error(iter.span), &mut out);
                    self.clauses(rest, inner);
                    self.frame().scopes.pop();
                    vec![]
                }
            },
            CompClause::If(c) => {
                let span = c.span;
                let c = self.cond(c);
                self.cx().flow = if c.known == Some(false) { c.no.clone() } else { c.yes };
                let body = if c.known == Some(false) { vec![] } else { self.clauses(rest, inner) };
                let after = std::mem::take(self.flow());
                self.cx().flow = after.join(c.no);
                if body.is_empty() {
                    return vec![st(TS::Expr(c.expr), span)];
                }
                vec![st(TS::If(c.expr, body, vec![]), span)]
            }
        }
    }

    pub fn comp_writes(&mut self, parts: &[&'a Expr], clauses: &'a [CompClause]) {
        let mut w = Writes::default();
        parts.iter().for_each(|p| scan::writes_expr(p, &mut w));
        for c in clauses {
            match c {
                CompClause::For { iter, .. } => scan::writes_expr(iter, &mut w),
                CompClause::If(c) => scan::writes_expr(c, &mut w),
            }
        }
        self.enter_loop(&w);
    }

    /// Element of a comprehension: converted to the expected type, or the one that fixes the type.
    fn comp_elem(&mut self, e: &'a Expr, t: Ty, known: bool) -> TExpr {
        let x = self.expr(e, known.then_some(t));
        let x = self.or_none(x);
        if known {
            // What an earlier round found out, or the type of a variable without a declared type.
            if !self.strict && self.is_inferred(t) && self.became_any(x.ty, t) && self.widen(x.ty, t, &Why::Element, x.span) {
                return x;
            }
            return self.coerce(x, t, &Why::Part);
        }
        if self.t.has_error(x.ty) {
            self.t.unify(t, ERROR);
            return x;
        }
        let x = self.none_is_optional(x);
        if self.gives_any(x.ty, t, true, &Why::Element, x.span) {
            return x;
        }
        // In a loop over `(1, "a")` the element is checked once for every type (`mixed.rs`).
        self.coerce(x, t, &Why::Mixed)
    }

    /// `map(print, xs)`: for the library a call without a result gives none.
    pub(super) fn or_none(&mut self, x: TExpr) -> TExpr {
        if !self.cxr().env.is_std || *self.t.kind_ref(x.ty) != TyK::Unit {
            return self.require_value(x);
        }
        let (span, ty) = (x.span, self.t.optional(BOOL));
        block(vec![st(TS::Expr(x), span)], TExpr::new(TK::None, ty, span))
    }

    fn elem_type(&mut self, want: Option<Ty>, at: Span) -> (Ty, bool) {
        match want.filter(|w| self.t.open_var(*w).is_none()) {
            Some(w) => (w, true),
            None => (want.unwrap_or_else(|| self.open(at, 0)), false),
        }
    }

    pub fn list_comp(&mut self, elt: &'a Expr, clauses: &'a [CompClause], want: Option<Ty>, span: Span) -> TExpr {
        self.comp_writes(&[elt], clauses);
        let (t, known) = self.elem_type(want, elt.span);
        let ty = self.t.list(t);
        let (s, out) = self.temp("out", TExpr::new(TK::ListLit(vec![]), ty, span));
        let target = out.clone();
        let mut push = |s: &mut Self| {
            let x = s.comp_elem(elt, t, known);
            vec![st(TS::Expr(builtin(Builtin::ListPush, vec![target.clone(), x], UNIT, span)), span)]
        };
        let mut ss = vec![s];
        let loops = match clauses {
            // One loop without a filter: the size is known.
            [CompClause::For { target, iter }] => match self.iter_any(iter) {
                Some(mut i) => {
                    if let Some(n) = i.len.take() {
                        i.setup.push(Self::reserve(&out, n, span));
                    }
                    self.run_loop(i, target, &mut push, None, iter.span)
                }
                None => {
                    self.t.unify(t, ERROR);
                    return TExpr::error(span);
                }
            },
            _ => self.clauses(clauses, &mut push),
        };
        ss.extend(loops);
        TExpr::new(TK::Block(ss, out.boxed()), ty, span)
    }

    fn reserve(out: &TExpr, n: TExpr, span: Span) -> TStmt {
        let call = st(TS::Expr(builtin(Builtin::ListReserve, vec![out.clone(), n.clone()], UNIT, span)), span);
        match &n.kind {
            // Lengths are never negative; the end of a range may be.
            TK::Int(v) if *v > 0 => call,
            TK::Builtin(..) => call,
            _ => st(TS::If(binary(BinOp::Gt, n, int_lit(0, span)), vec![call], vec![]), span),
        }
    }

    /// All elements of a source as a list.
    pub fn collect_list(&mut self, i: &mut IterSrc, span: Span) -> TExpr {
        let IterSrc { setup, src, len } = std::mem::replace(
            i,
            IterSrc { setup: vec![], src: Src::Walk { cond: boolean(false, span), elem: nothing(span), step: vec![], index: None }, len: None },
        );
        let t = match &src {
            Src::Range { elem, .. } | Src::Walk { elem, .. } => elem.ty,
        };
        let ty = self.t.list(t);
        let mut ss = setup;
        let (s, out) = self.temp("out", TExpr::new(TK::ListLit(vec![]), ty, span));
        ss.push(s);
        if let Some(n) = len {
            ss.push(Self::reserve(&out, n, span));
        }
        let push = |x: TExpr| vec![st(TS::Expr(builtin(Builtin::ListPush, vec![out.clone(), x], UNIT, span)), span)];
        ss.push(match src {
            Src::Range { var, start, end, step, elem } => st(TS::ForRange { var, start, end, step, body: push(elem) }, span),
            Src::Walk { cond, elem, step, .. } => st(TS::Loop { cond, body: push(elem), step }, span),
        });
        TExpr::new(TK::Block(ss, out.boxed()), ty, span)
    }

    pub fn set_comp(&mut self, elt: &'a Expr, clauses: &'a [CompClause], want: Option<Ty>, span: Span) -> TExpr {
        self.comp_writes(&[elt], clauses);
        let (t, known) = self.elem_type(want, elt.span);
        let ty = self.t.set(t);
        let (s, out) = self.temp("out", TExpr::new(TK::SetLit(vec![]), ty, span));
        let target = out.clone();
        let loops = self.clauses(clauses, &mut |s| {
            let x = s.comp_elem(elt, t, known);
            vec![st(TS::Expr(builtin(Builtin::SetAdd, vec![target.clone(), x], UNIT, span)), span)]
        });
        let mut ss = vec![s];
        ss.extend(loops);
        self.need(Op::Hash, t, span);
        TExpr::new(TK::Block(ss, out.boxed()), ty, span)
    }

    pub fn dict_comp(&mut self, key: &'a Expr, value: &'a Expr, clauses: &'a [CompClause], want: Option<(Ty, Ty)>, span: Span) -> TExpr {
        self.comp_writes(&[key, value], clauses);
        let (kt, known_k) = self.elem_type(want.map(|w| w.0), key.span);
        let (vt, known_v) = self.elem_type(want.map(|w| w.1), value.span);
        let ty = self.t.dict(kt, vt);
        let (s, out) = self.temp("out", TExpr::new(TK::DictLit(vec![]), ty, span));
        let target = out.clone();
        let loops = self.clauses(clauses, &mut |s| {
            let k = s.comp_elem(key, kt, known_k);
            let v = s.comp_elem(value, vt, known_v);
            let place = TExpr::new(TK::DictIndex(target.clone().boxed(), k.boxed()), vt, span);
            vec![st(TS::Assign(place, v), span)]
        });
        let mut ss = vec![s];
        ss.extend(loops);
        self.need(Op::Hash, kt, span);
        TExpr::new(TK::Block(ss, out.boxed()), ty, span)
    }
}

fn nothing(span: Span) -> TExpr {
    super::calls::nothing(span)
}
