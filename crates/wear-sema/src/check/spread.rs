//! Values that stand for several: `*xs` in literals and calls, `**d` in dicts, `*args`
//! parameters, and `name := value`.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::iter::{IterSrc, Src};
use super::order::Acts;
use super::*;
use wear_ir::{BinOp, Builtin};
use wear_syntax::ast::{Expr, ExprKind, Ident};

/// A parameter as far as the distribution of arguments is concerned.
pub struct Shape<'a> {
    pub name: Name,
    pub ident: Option<&'a Ident>,
    pub optional: bool,
    /// `*args`
    pub star: bool,
    /// Follows `*` or `*args`: only passed by name.
    pub named: bool,
    /// `**options`
    pub rest: bool,
}

impl<'a> Shape<'a> {
    pub fn plain(name: Name, optional: bool) -> Shape<'a> {
        Shape { name, ident: None, optional, star: false, named: false, rest: false }
    }

    pub fn of(params: &'a [ast::Param]) -> Vec<Shape<'a>> {
        let shape = |p: &'a ast::Param| Shape {
            name: p.name.name.clone(),
            ident: Some(&p.name),
            optional: p.default.is_some(),
            star: p.star,
            named: p.named,
            rest: p.rest,
        };
        params.iter().map(shape).collect()
    }
}

/// A part of `[1, *xs]`.
#[derive(Clone)]
pub enum Piece<'a> {
    One(Av<'a>),
    All(Av<'a>),
}

/// The same after checking.
enum Part {
    One(TExpr),
    /// A list, or (for sets) a set.
    Whole(TExpr),
    Each(IterSrc),
}

/// Larger than every length and still exact in JavaScript.
pub(super) const END: i128 = (1 << 53) - 1;

fn st(kind: TS, span: Span) -> TStmt {
    TStmt { kind, span }
}

fn is_star(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Star(_))
}

pub fn has_star(xs: &[Expr]) -> bool {
    xs.iter().any(is_star)
}

/// Evaluating it neither changes anything nor depends on when it happens.
pub(super) fn inert(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None | ExprKind::Name(_) => true,
        ExprKind::Lambda { .. } => true,
        ExprKind::Attr { obj, .. } => inert(obj),
        ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().all(inert),
        _ => false,
    }
}

fn has_call(e: &Expr) -> bool {
    let mut found = matches!(e.kind, ExprKind::Call { .. });
    crate::scan::each_child(e, &mut |c| found |= has_call(c));
    found
}

/// An operand whose value nobody else can hold.
fn is_fresh(x: &TExpr) -> bool {
    match &x.kind {
        TK::ListLit(_) => true,
        TK::Builtin(b, _) => matches!(b, Builtin::ListCopy | Builtin::ListSlice | Builtin::ListConcat | Builtin::ListRepeat),
        _ => false,
    }
}

impl<'a> Checker<'a> {
    // ------------------------------------------------------------- `:=`

    pub(super) fn walrus(&mut self, name: &'a Ident, value: &'a Expr, want: Option<Ty>, wide: bool, span: Span) -> TExpr {
        let d = self.dest_name(&name.name, name.span);
        let hint = self.dest_type(&d).or(want);
        let x = self.value(value, hint);
        let ss = self.store(d, x, span);
        let r = match self.resolve(&name.name) {
            Res::Var(v) => self.read_var(v, name.span, wide),
            Res::Entry(Entry { var: Some(g), .. }) => self.read_global(g, name.span, wide),
            _ => TExpr::error(span),
        };
        block(ss, r)
    }

    // ---------------------------------------------------------- literals

    pub(super) fn no_common_type(&mut self, a: Ty, b: &TExpr) {
        self.note_odd_parts(a, b.ty);
        let (x, y) = (self.show(a), self.show(b.ty));
        self.diag(
            Diag::error(
                b.span,
                format!("elements must have one type: `{x}` and `{y}` do not go together"),
                format!("semua elemen harus setipe: `{x}` dan `{y}` tidak cocok"),
            )
            .help(
                "for a fixed number of values use a tuple `(a, b)` or a struct; with `import json` at the top, lists may mix types as in JSON",
                "untuk jumlah nilai yang tetap pakai tuple `(a, b)` atau struct; dengan `impor json` di awal berkas, isi daftar boleh campuran seperti JSON",
            ),
        );
    }

    fn pieces(xs: &'a [Expr]) -> Vec<Piece<'a>> {
        let piece = |x: &'a Expr| match &x.kind {
            ExprKind::Star(e) => Piece::All(Av::E(e)),
            _ => Piece::One(Av::E(x)),
        };
        xs.iter().map(piece).collect()
    }

    /// Checks the parts of a literal and finds the common type of the elements.
    fn parts(&mut self, pieces: Vec<Piece<'a>>, want: Option<Ty>, set: bool) -> Option<(Vec<Part>, Ty)> {
        let known = want.filter(|w| self.t.open_var(*w).is_none());
        let mut common = known;
        let mut out = vec![];
        for p in pieces {
            let mut now = vec![];
            match p {
                Piece::One(v) => {
                    let any = if let (Av::E(e), true) = (&v, want.is_none()) { self.any_part(e) } else { None };
                    let x = self.av(&v, any.or(if is_choice(&v) { known } else { common }));
                    if let Av::E(e) = &v {
                        self.note_part(e, x.ty);
                    }
                    now.push(Part::One(self.require_value(x)));
                }
                Piece::All(Av::E(e)) if matches!(e.kind, ExprKind::Call { .. }) => now.push(Part::Each(self.iter_expr(e)?)),
                Piece::All(v) => {
                    let hint = common.map(|t| if set { self.t.set(t) } else { self.t.list(t) });
                    let x = match &v {
                        Av::Rest(x, _) => x.clone(),
                        _ => self.av(&v, hint),
                    };
                    let x = self.require_value(x);
                    let x = self.plain_tuple(x);
                    match self.kind(x.ty) {
                        TyK::Tuple(_) => {
                            let (ss, fields) = self.tuple_parts(x);
                            if !ss.is_empty() {
                                now.push(Part::Each(IterSrc { setup: ss, src: nowhere(e_span(&v)), len: None }));
                            }
                            now.extend(fields.into_iter().map(Part::One));
                        }
                        TyK::List(_) if !set => now.push(Part::Whole(x)),
                        TyK::Set(_) if set => now.push(Part::Whole(x)),
                        _ => now.push(Part::Each(self.iter_value(x)?)),
                    }
                }
            }
            for p in now {
                let probe = match &p {
                    Part::One(x) => Some(x.clone()),
                    Part::Whole(x) => match self.kind(x.ty) {
                        TyK::List(t) | TyK::Set(t) => Some(TExpr { ty: t, ..TExpr::error(x.span) }),
                        _ => None,
                    },
                    Part::Each(IterSrc { src: Src::Range { elem, .. } | Src::Walk { elem, .. }, .. }) => {
                        (!matches!(elem.kind, TK::Print(..))).then(|| elem.clone())
                    }
                };
                if let (Some(x), None) = (probe, known) {
                    common = match common {
                        None => Some(x.ty),
                        Some(c) => match self.join_parts(c, x.ty, x.span) {
                            Some(t) => Some(t),
                            None => {
                                self.no_common_type(c, &x);
                                return None;
                            }
                        },
                    };
                }
                out.push(p);
            }
        }
        let mut t = match common.or(want) {
            Some(t) => t,
            None => self.t.fresh(),
        };
        if *self.t.kind_ref(t) == TyK::NoneT {
            let v = self.t.fresh();
            t = self.t.optional(v);
        }
        Some((out, t))
    }

    /// The fields of a tuple, with what must run before they are read.
    pub(super) fn tuple_parts(&mut self, x: TExpr) -> (TBlock, Vec<TExpr>) {
        let span = x.span;
        let TyK::Tuple(ts) = self.kind(x.ty) else { return (vec![], vec![]) };
        if let TK::TupleLit(parts) = x.kind {
            return (vec![], parts);
        }
        let (ss, r) = if x.is_simple() { (vec![], x) } else { self.hoist(x, "t") };
        let field = |(i, t): (usize, &Ty)| TExpr::new(TK::TupleField(r.clone().boxed(), i as u32), *t, span);
        (ss, ts.iter().enumerate().map(field).collect())
    }

    /// The same when a field may be read twice or not at all.
    pub(super) fn tuple_fields(&mut self, x: TExpr) -> (TBlock, Vec<TExpr>) {
        let (mut ss, r) = if x.is_simple() { (vec![], x) } else { self.hoist(x, "t") };
        let (more, parts) = self.tuple_parts(r);
        ss.extend(more);
        (ss, parts)
    }

    /// The list `[a, *b, c]`; `want` is the type of its elements.
    pub(super) fn pack(&mut self, pieces: Vec<Piece<'a>>, want: Option<Ty>, span: Span) -> TExpr {
        if let ([Piece::All(Av::Rest(x, true))], None) = (&pieces[..], want) {
            return x.clone();
        }
        let Some((parts, t)) = self.in_table(span, |s| s.parts(pieces, want, false)) else { return TExpr::error(span) };
        let ty = self.t.list(t);
        let mut parts = parts.into_iter().peekable();
        let mut head = vec![];
        while let Some(Part::One(x)) = parts.next_if(|p| matches!(p, Part::One(_))) {
            let x = self.as_set(x, t);
            head.push(self.coerce(x, t, &Why::Element));
        }
        if parts.peek().is_none() {
            return TExpr::new(TK::ListLit(head), ty, span);
        }
        let mut start = TExpr::new(TK::ListLit(head), ty, span);
        let empty = matches!(&start.kind, TK::ListLit(h) if h.is_empty());
        if let Some(Part::Whole(x)) = parts.next_if(|p| empty && matches!(p, Part::Whole(x) if self.same_elements(x.ty, t))) {
            start = if is_fresh(&x) { x } else { builtin(Builtin::ListCopy, vec![x], ty, span) };
            if parts.peek().is_none() {
                return start;
            }
        }
        let (s, out) = self.temp("out", start);
        let mut ss = vec![s];
        for p in parts {
            let push = |x: TExpr| st(TS::Expr(builtin(Builtin::ListPush, vec![out.clone(), x], UNIT, span)), span);
            match p {
                Part::One(x) => {
                    let x = self.as_set(x, t);
                    let x = self.coerce(x, t, &Why::Element);
                    ss.push(push(x));
                }
                Part::Whole(x) if self.same_elements(x.ty, t) => {
                    ss.push(st(TS::Expr(builtin(Builtin::ListExtend, vec![out.clone(), x], UNIT, span)), span));
                }
                Part::Whole(x) => {
                    let Some(src) = self.iter_value(x) else { return TExpr::error(span) };
                    ss.extend(self.for_each(src, t, &push, span));
                }
                Part::Each(src) => ss.extend(self.for_each(src, t, &push, span)),
            }
        }
        TExpr::new(TK::Block(ss, out.boxed()), ty, span)
    }

    /// `s.union(xs, ys)`: where sets are expected, everything that can be iterated will do.
    fn as_set(&mut self, x: TExpr, t: Ty) -> TExpr {
        if matches!(self.t.kind_ref(t), TyK::Set(_)) { self.collected(x, t) } else { x }
    }

    fn same_elements(&mut self, container: Ty, t: Ty) -> bool {
        match self.t.get(container) {
            TyK::List(u) | TyK::Set(u) => self.t.zonk(u) == self.t.zonk(t),
            _ => false,
        }
    }

    /// Runs `push` for every element, converted to `t`.
    fn for_each(&mut self, i: IterSrc, t: Ty, push: &dyn Fn(TExpr) -> TStmt, span: Span) -> TBlock {
        let mut ss = i.setup;
        match i.src {
            Src::Range { var, start, end, step, elem } => {
                let body = vec![push(self.coerce(elem, t, &Why::Element))];
                ss.push(st(TS::ForRange { var, start, end, step, body }, span));
            }
            Src::Walk { elem, .. } if matches!(elem.kind, TK::Print(..)) => {}
            Src::Walk { cond, elem, step, .. } => {
                let body = vec![push(self.coerce(elem, t, &Why::Element))];
                ss.push(st(TS::Loop { cond, body, step }, span));
            }
        }
        ss
    }

    pub(super) fn star_list(&mut self, xs: &'a [Expr], want: Option<Ty>, span: Span) -> TExpr {
        self.pack(Self::pieces(xs), want, span)
    }

    pub(super) fn star_set(&mut self, xs: &'a [Expr], want: Option<Ty>, span: Span) -> TExpr {
        let Some((parts, t)) = self.parts(Self::pieces(xs), want, true) else { return TExpr::error(span) };
        self.need(Op::Hash, t, span);
        let ty = self.t.set(t);
        let mut parts = parts.into_iter().peekable();
        let mut start = TExpr::new(TK::SetLit(vec![]), ty, span);
        if let Some(Part::Whole(x)) = parts.next_if(|p| matches!(p, Part::Whole(x) if self.same_elements(x.ty, t))) {
            start = builtin(Builtin::SetCopy, vec![x], ty, span);
        }
        let (s, out) = self.temp("out", start);
        let mut ss = vec![s];
        for p in parts {
            let add = |x: TExpr| st(TS::Expr(builtin(Builtin::SetAdd, vec![out.clone(), x], UNIT, span)), span);
            let src = match p {
                Part::One(x) => {
                    let x = self.coerce(x, t, &Why::Element);
                    ss.push(add(x));
                    continue;
                }
                Part::Whole(x) => match self.iter_value(x) {
                    Some(src) => src,
                    None => return TExpr::error(span),
                },
                Part::Each(src) => src,
            };
            ss.extend(self.for_each(src, t, &add, span));
        }
        TExpr::new(TK::Block(ss, out.boxed()), ty, span)
    }

    pub(super) fn star_tuple(&mut self, xs: &'a [Expr], span: Span) -> TExpr {
        let mut setup = vec![];
        let mut items = vec![];
        for (at, x) in xs.iter().enumerate() {
            let ExprKind::Star(e) = &x.kind else {
                let v = self.value(x, None);
                items.push(self.none_is_optional(v));
                continue;
            };
            let v = self.value(e, None);
            let v = self.plain_tuple(v);
            match self.kind(v.ty) {
                TyK::Tuple(_) => {
                    if v.is_simple() || matches!(v.kind, TK::TupleLit(_)) {
                        items.extend(self.tuple_parts(v).1);
                        continue;
                    }
                    // What stands before it is evaluated first.
                    for i in &mut items {
                        let (ss, r) = self.hoist(std::mem::replace(i, TExpr::error(span)), "v");
                        setup.extend(ss);
                        *i = r;
                    }
                    let (ss, fields) = self.tuple_parts(v);
                    setup.extend(ss);
                    items.extend(fields);
                }
                TyK::Error => return TExpr::error(span),
                _ => {
                    // Nobody knows how many there are: a `tuple[T, ...]`.
                    let mut pieces: Vec<Piece<'a>> = items.into_iter().map(|i| Piece::One(Av::T(i))).collect();
                    pieces.push(Piece::All(Av::T(TExpr { span: x.span, ..v })));
                    pieces.extend(Self::pieces(&xs[at + 1..]));
                    let list = self.pack(pieces, None, span);
                    let all = self.prelude_call("tuple", vec![list], span);
                    return block(setup, all);
                }
            }
        }
        let ty = self.t.tuple(items.iter().map(|i| i.ty).collect());
        block(setup, TExpr::new(TK::TupleLit(items), ty, span))
    }

    /// `{**a, "k": 1, **b}`
    pub(super) fn star_dict(&mut self, kvs: &'a [(Option<Expr>, Expr)], want: Option<(Ty, Ty)>, span: Span) -> TExpr {
        enum Entry {
            One(TExpr, TExpr),
            All(TExpr, Ty, Ty),
        }
        let fixed = want.filter(|w| self.t.open_var(w.0).is_none() && self.t.open_var(w.1).is_none());
        let mut common = fixed;
        let mut items = vec![];
        for (k, v) in kvs {
            let (kx, vx, item) = match k {
                Some(k) => {
                    let k = self.value(k, common.map(|c| c.0));
                    let v = self.value(v, common.map(|c| c.1));
                    (k.clone(), v.clone(), Entry::One(k, v))
                }
                None => {
                    let hint = common.map(|c| self.t.dict(c.0, c.1));
                    let d = self.value(v, hint);
                    let texts = common.is_some_and(|c| fixed.is_some() && *self.t.kind_ref(c.0) == TyK::Str);
                    let any = if texts { None } else { self.copied_any_dict(&d) };
                    let d = any.unwrap_or_else(|| if matches!(self.kind(d.ty), TyK::Nom(..)) { self.as_dict(d, false) } else { d });
                    match self.kind(d.ty) {
                        TyK::Dict(a, b) => {
                            let part = |t: Ty| TExpr { ty: t, ..TExpr::error(v.span) };
                            (part(a), part(b), Entry::All(d, a, b))
                        }
                        TyK::Error => return TExpr::error(span),
                        _ => {
                            let shown = self.show(d.ty);
                            self.err(v.span, format!("`**` needs a dict, not `{shown}`"), format!("`**` memerlukan dict, bukan `{shown}`"));
                            return TExpr::error(span);
                        }
                    }
                }
            };
            items.push(item);
            if fixed.is_some() {
                continue;
            }
            common = match common {
                None => Some((kx.ty, vx.ty)),
                Some((a, b)) => match (self.join_types(a, kx.ty), self.join_parts(b, vx.ty, vx.span)) {
                    (Some(a), Some(b)) => Some((a, b)),
                    (None, _) => {
                        self.no_common_type(a, &kx);
                        return TExpr::error(span);
                    }
                    _ => {
                        self.no_common_type(b, &vx);
                        return TExpr::error(span);
                    }
                },
            };
        }
        let Some((kt, mut vt)) = common else { return TExpr::error(span) };
        if *self.t.kind_ref(vt) == TyK::NoneT {
            let v = self.t.fresh();
            vt = self.t.optional(v);
        }
        self.need(Op::Hash, kt, span);
        let ty = self.t.dict(kt, vt);
        let same = |s: &mut Self, a: Ty, b: Ty| s.t.zonk(a) == s.t.zonk(kt) && s.t.zonk(b) == s.t.zonk(vt);
        let mut items = items.into_iter().peekable();
        let mut start = TExpr::new(TK::DictLit(vec![]), ty, span);
        if let Some(Entry::All(d, ..)) = items.next_if(|i| matches!(i, Entry::All(_, a, b) if same(self, *a, *b))) {
            start = builtin(Builtin::DictCopy, vec![d], ty, span);
        }
        let (s, out) = self.temp("out", start);
        let mut ss = vec![s];
        for i in items {
            let mut body = vec![];
            let (k, v, walk) = match i {
                Entry::One(k, v) => (k, v, None),
                Entry::All(d, a, b) => {
                    let IterSrc { setup, src, .. } = self.dict_walk(d, a, b, "items", span);
                    ss.extend(setup);
                    let Src::Walk { cond, elem: TExpr { kind: TK::TupleLit(kv), .. }, step, .. } = src else { continue };
                    let mut kv = kv.into_iter();
                    let (Some(k), Some(v)) = (kv.next(), kv.next()) else { continue };
                    (k, v, Some((cond, step)))
                }
            };
            let k = self.coerce(k, kt, &Why::Element);
            let v = self.coerce(v, vt, &Why::Element);
            // Python evaluates the key first.
            let (s, k) = self.hoist(k, "k");
            body.extend(s);
            let place = TExpr::new(TK::DictIndex(out.clone().boxed(), k.boxed()), vt, span);
            body.push(st(TS::Assign(place, v), span));
            match walk {
                Some((cond, step)) => ss.push(st(TS::Loop { cond, body, step }, span)),
                None => ss.extend(body),
            }
        }
        TExpr::new(TK::Block(ss, out.boxed()), ty, span)
    }

    // ------------------------------------------------------------- calls

    /// Evaluates the `*xs` among the arguments of a call. Tuples become ordinary arguments, the
    /// others `Av::Rest`. `None`: a mistake was reported.
    pub(super) fn star_args(&mut self, args: &'a [ast::Arg]) -> Option<(TBlock, Vec<CallArg<'a>>)> {
        let mut ss = vec![];
        let mut out: Vec<CallArg<'a>> = vec![];
        let mut ok = true;
        for a in args {
            let named = a.name.as_ref().filter(|n| &*n.name == "**");
            let e = match &a.value.kind {
                _ if named.is_some() => &a.value,
                ExprKind::Star(e) => &**e,
                _ => {
                    out.push(CallArg { name: a.name.as_ref(), value: Av::E(&a.value) });
                    continue;
                }
            };
            if !inert(e) {
                self.hold_before(&mut out, &mut ss);
            }
            let x = self.value(e, None);
            if named.is_some() {
                let x = if self.is_json(x.ty) {
                    self.method_call_typed(x, "as_dict", vec![], e.span)
                } else if self.container_in(x.ty).is_some_and(|t| matches!(self.t.kind_ref(t), TyK::Dict(..))) {
                    self.method_call_typed(x, "__held__", vec![], e.span)
                } else {
                    x
                };
                match self.kind(x.ty) {
                    // `**{}`, or a parameter that gets only such a dict: nobody has told what its keys are.
                    TyK::Dict(k, _) if matches!(self.t.kind_ref(k), TyK::Var(_)) && self.t.unify(k, STR) => {}
                    TyK::Dict(k, _) if *self.t.kind_ref(k) == TyK::Str => {}
                    TyK::Named(names, types) => {
                        for (i, (n, t)) in names.iter().zip(types.iter()).enumerate() {
                            let value = TExpr::new(TK::TupleField(x.clone().boxed(), i as u32), *t, e.span);
                            out.push(CallArg { name: self.arg_names.get(n).copied(), value: Av::T(value) });
                        }
                        continue;
                    }
                    TyK::Error => {
                        ok = false;
                        continue;
                    }
                    _ => {
                        let shown = self.show(x.ty);
                        self.err(
                            e.span,
                            format!("`**` in a call needs a dict with names as keys, not `{shown}`"),
                            format!("`**` dalam pemanggilan memerlukan dict dengan nama sebagai kunci, bukan `{shown}`"),
                        );
                        ok = false;
                        continue;
                    }
                }
                let (s, r) = if x.is_simple() { (vec![], x) } else { self.hoist(x, "named") };
                ss.extend(s);
                out.push(CallArg { name: named, value: Av::T(r) });
                continue;
            }
            let x = self.plain_tuple(x);
            match self.kind(x.ty) {
                TyK::Error => ok = false,
                TyK::Tuple(_) => {
                    let (s, parts) = self.tuple_parts(x);
                    ss.extend(s);
                    out.extend(parts.into_iter().map(|p| CallArg { name: None, value: Av::T(p) }));
                }
                k => {
                    let list = match k {
                        TyK::List(_) => Some(x),
                        _ => {
                            // Its elements are read here.
                            self.hold_before(&mut out, &mut ss);
                            self.iter_value(x).map(|mut i| self.collect_list(&mut i, e.span))
                        }
                    };
                    let Some(x) = list else {
                        ok = false;
                        continue;
                    };
                    let fresh = is_fresh(&x) || matches!(x.kind, TK::Block(..));
                    let (s, r) = if x.is_simple() { (vec![], x) } else { self.hoist(x, "xs") };
                    ss.extend(s);
                    out.push(CallArg { name: None, value: Av::Rest(TExpr { span: a.value.span, ..r }, fresh) });
                }
            }
        }
        if !ok {
            self.check_only(&out);
            return None;
        }
        if out.iter().any(|a| a.is_named_rest()) && out.iter().filter(|a| matches!(a.value, Av::E(e) if !inert(e))).count() > 1 {
            // The dict gives the other parameters their values, so the arguments do not stay in this order.
            out = out.into_iter().map(|a| if a.is_named_rest() { a } else { self.evaluated(a, &mut ss) }).collect();
        }
        Some((ss, out))
    }

    /// The arguments in front of `*f()` are evaluated first.
    fn hold_before(&mut self, out: &mut [CallArg<'a>], ss: &mut TBlock) {
        for o in out {
            let x = match &o.value {
                Av::E(e) if !inert(e) || matches!(e.kind, ExprKind::Name(_)) => self.value(e, None),
                Av::T(x) if !x.is_simple() => x.clone(),
                _ => continue,
            };
            let (s, r) = self.hoist(x, "arg");
            ss.extend(s);
            o.value = Av::T(r);
        }
    }

    /// `def __init__(self, a, **options): super().__init__(**options)`: a function that only hands them on
    /// gets the arguments themselves instead of a dict, so each keeps its type.
    pub(super) fn hand_on(&mut self, def: &'a ast::FuncDef, args: &mut Vec<CallArg<'a>>, setup: &mut TBlock, span: Span) -> bool {
        let Some((last, others)) = def.params.split_last() else { return false };
        if args.iter().any(|a| a.is_named_rest() || matches!(a.value, Av::Maybe(..))) || !scan::only_handed_on(&def.body, &last.name.name) {
            return false;
        }
        let known = |a: &CallArg| a.name.is_none_or(|n| others.iter().any(|p| p.name.name == n.name));
        self.in_turn(args, &|a| !known(a), setup);
        let place = args.iter().rposition(|a| !known(a)).map_or(args.len(), |i| args[..i].iter().filter(|a| known(a)).count());
        let (known, extra): (Vec<_>, Vec<_>) = std::mem::take(args).into_iter().partition(known);
        *args = known;
        let (mut names, mut values) = (vec![], vec![]);
        for a in &extra {
            let Some(n) = a.name else { continue };
            let x = self.av(&a.value, None);
            let x = self.require_value(x);
            let ty = self.settle(x.ty);
            self.arg_names.insert(n.name.clone(), n);
            names.push(n.name.clone());
            values.push(TExpr { ty, ..x });
        }
        let types = values.iter().map(|x| x.ty).collect();
        let ty = self.t.mk(TyK::Named(names.into(), types));
        // There is no value without parts.
        let kind = if values.is_empty() { TK::Bool(false) } else { TK::TupleLit(values) };
        args.insert(place, CallArg { name: Some(&last.name), value: Av::T(TExpr::new(kind, ty, span)) });
        true
    }

    /// The value of the argument is computed in `setup`, unless nobody can tell when that happens.
    pub(super) fn evaluated(&mut self, a: CallArg<'a>, setup: &mut TBlock) -> CallArg<'a> {
        let x = match a.value {
            Av::E(e) if !inert(e) || matches!(e.kind, ExprKind::Name(_)) => {
                let x = self.value(e, None);
                self.require_value(x)
            }
            Av::T(x) if !x.is_simple() => x,
            _ => return a,
        };
        let (s, r) = self.hoist(x, "arg");
        setup.extend(s);
        CallArg { name: a.name, value: Av::T(r) }
    }

    /// `f(z=one(), a=two(), y=three())` with `def f(a, **options)`: the arguments for `options` are evaluated as one, so
    /// those between them get their values before.
    pub(super) fn in_turn(&mut self, args: &mut Vec<CallArg<'a>>, extra: &dyn Fn(&CallArg<'a>) -> bool, setup: &mut TBlock) {
        let first = args.iter().position(extra).unwrap_or(0);
        let last = args.iter().rposition(extra).unwrap_or(0);
        if (first..last).any(|i| !extra(&args[i]) && matches!(args[i].value, Av::E(e) if !inert(e))) {
            let behind = args.split_off(last);
            *args = std::mem::take(args).into_iter().map(|a| self.evaluated(a, setup)).chain(behind).collect();
        }
    }

    /// `f(1, **d)`: every parameter that has no argument gets its value from the dict, by its name.
    pub(super) fn spread_names(&mut self, name: &str, params: &[Shape<'a>], args: Vec<CallArg<'a>>, setup: &mut TBlock, span: Span) -> Option<Vec<CallArg<'a>>> {
        let (mut rest, args): (Vec<_>, Vec<_>) = args.into_iter().partition(|a| a.is_named_rest());
        let (plain, mut named): (Vec<_>, Vec<_>) = args.into_iter().partition(|a| a.name.is_none());
        let first = rest.pop()?;
        if !rest.is_empty() || plain.iter().any(|a| matches!(a.value, Av::Rest(..))) {
            self.err(
                first.span(),
                "a call can have only one `**d`, and no `*xs` next to it",
                "satu pemanggilan hanya boleh punya satu `**d`, tanpa `*xs` di sampingnya",
            );
            return None;
        }
        let Av::T(d) = first.value else { return None };
        let at = d.span;
        let TyK::Dict(_, v) = self.kind(d.ty) else { return None };
        let given = plain.len();
        let (mut out, mut names, mut needed, mut taken) = (vec![], vec![], vec![], vec![]);
        let mut plain = plain.into_iter();
        for (i, p) in params.iter().filter(|p| !p.star).enumerate() {
            let to = p.ident.filter(|_| p.named);
            let key = str_lit(&p.name, at);
            if i < given && !p.named {
                out.extend(plain.next());
                taken.push(key);
            } else if let Some(k) = named.iter().position(|a| a.name.is_some_and(|n| n.name == p.name)) {
                out.push(CallArg { name: to, value: named.remove(k).value });
                if !p.rest {
                    taken.push(key);
                }
            } else {
                let x = TExpr::new(TK::DictIndex(d.clone().boxed(), key.clone().boxed()), v, at);
                let test = p.optional.then(|| builtin(Builtin::DictHas, vec![d.clone(), key.clone()], BOOL, at));
                if test.is_none() {
                    needed.push(key.clone());
                }
                names.push(key);
                out.push(CallArg { name: to, value: Av::Maybe(test, x) });
            }
        }
        out.extend(plain);
        out.extend(named);
        let texts = self.t.list(STR);
        let [needed, names, taken] = [needed, names, taken].map(|xs| TExpr::new(TK::ListLit(xs), texts, at));
        let rest = boolean(params.iter().any(|p| p.rest), at);
        let check = self.prelude_call("__check_names", vec![d, str_lit(name, at), needed, names, taken, rest], span);
        setup.push(st(TS::Expr(check), span));
        Some(out)
    }

    /// Number of arguments, unless a list among them hides it.
    pub(super) fn arg_count(args: &[CallArg<'a>]) -> Option<usize> {
        (!args.iter().any(|a| matches!(a.value, Av::Rest(..)) || a.is_named_rest())).then_some(args.len())
    }

    /// Chooses among functions with the same name; one with `*args` takes a list of any length.
    pub(super) fn pick_for(&self, fs: &[FnId], args: &[CallArg<'a>]) -> FnId {
        if let [f] = fs {
            return *f;
        }
        // `product(xs, repeat=2)` is not `product(a, b)`.
        let places = args.iter().filter(|a| a.name.is_none()).count();
        let knows = |f: &FnId| {
            let ps = self.d.func(*f).params();
            args.iter().filter(|a| !a.is_named_rest()).filter_map(|a| a.name).all(|n| ps.iter().any(|p| p.rest || p.name.name == n.name))
                && (ps.iter().any(|p| p.star) || places <= ps.iter().filter(|p| !p.named).count())
        };
        let fitting: Vec<FnId> = fs.iter().copied().filter(knows).collect();
        let fs = if fitting.is_empty() { fs } else { &fitting };
        self.pick(fs, Self::arg_count(args).or(Some(usize::MAX)))
    }

    pub(super) fn method_for(&mut self, ty: Ty, name: &str, args: &[CallArg<'a>]) -> Option<(FnId, Ty)> {
        self.find_method(ty, name, Self::arg_count(args).or(Some(usize::MAX)))
    }

    pub(super) fn arg_pieces(args: Vec<CallArg<'a>>) -> Vec<Piece<'a>> {
        let piece = |a: CallArg<'a>| match a.value {
            v @ Av::Rest(..) => Piece::All(v),
            v => Piece::One(v),
        };
        args.into_iter().map(piece).collect()
    }

    /// Gives every element of a list among the arguments its parameter, and collects the values
    /// for `*args`. `defaults`: parameters may stay empty when the list is short.
    pub(super) fn spread(
        &mut self,
        name: &str,
        shape: &[Shape<'a>],
        args: Vec<CallArg<'a>>,
        defaults: bool,
        span: Span,
    ) -> Option<(TBlock, Vec<CallArg<'a>>)> {
        let star = shape.iter().find(|p| p.star);
        let is_rest = |a: &CallArg<'a>| matches!(a.value, Av::Rest(..));
        if star.is_none() && !args.iter().any(is_rest) {
            return Some((vec![], args));
        }
        let (mut plain, mut named): (Vec<_>, Vec<_>) = args.into_iter().partition(|a| a.name.is_none());
        // Made by the compiler: the list for `*args`, next to the names of the others.
        if let Some(i) = named.iter().position(|a| is_rest(a) && a.name.is_some_and(|n| star.is_some_and(|p| p.name == n.name))) {
            let list = CallArg { name: None, value: named.remove(i).value };
            plain.push(CallArg { name: star.and_then(|p| p.ident), value: Av::Pack(Self::arg_pieces(vec![list]), span) });
            return Some((vec![], plain.into_iter().chain(named).collect()));
        }
        if let (Some(p), Some(n)) = (star, named.iter().filter_map(|a| a.name).find(|n| star.is_some_and(|p| p.name == n.name))) {
            self.diag(
                Diag::error(
                    n.span,
                    format!("`{}` collects values that are passed by position", p.name),
                    format!("`{}` mengumpulkan nilai yang diberikan berdasarkan posisi", p.name),
                )
                .help(format!("write `{name}(1, 2)` or `{name}(*xs)`"), format!("tulis `{name}(1, 2)` atau `{name}(*xs)`")),
            );
            return None;
        }
        let fixed: Vec<&Shape> = shape.iter().filter(|p| !p.star && !p.named).collect();
        let first = plain.iter().position(is_rest);
        let pack = |items: Vec<CallArg<'a>>| CallArg { name: star.and_then(|p| p.ident), value: Av::Pack(Self::arg_pieces(items), span) };
        let finish = |ss: TBlock, plain: Vec<CallArg<'a>>, named: Vec<CallArg<'a>>| Some((ss, plain.into_iter().chain(named).collect()));
        // The fixed parameters get their values one by one.
        if star.is_some() && first.is_none_or(|f| f >= fixed.len()) {
            let more = plain.split_off(plain.len().min(fixed.len()));
            plain.push(pack(more));
            return finish(vec![], plain, named);
        }
        let first = first.unwrap_or(0);
        if first > fixed.len() {
            plain.retain(|a| !is_rest(a));
            return finish(vec![], plain, named);
        }
        let tail = plain.split_off(first);
        let mut ss = vec![];
        let list = match &tail[..] {
            [CallArg { value: Av::Rest(x, _), .. }] => x.clone(),
            _ => {
                let x = self.pack(Self::arg_pieces(tail), None, span);
                if matches!(x.kind, TK::Error) {
                    return None;
                }
                let (s, r) = self.hoist(x, "xs");
                ss.extend(s);
                r
            }
        };
        let at = list.span;
        let ty = self.concrete(list.ty);
        let &TyK::List(t) = self.t.kind_ref(ty) else { return None };
        let open: Vec<&&Shape> = fixed[first..].iter().take_while(|p| !named.iter().any(|a| a.name.is_some_and(|n| n.name == p.name))).collect();
        let need = open.iter().filter(|p| !p.optional).count();
        let nothing = self.gets_nothing(&list, t);
        if need == 0 && star.is_none() && nothing {
            return finish(ss, plain, named);
        }
        let max = if defaults { open.len() } else { need };
        let exact = star.is_none();
        // `f(xs.pop(), *xs)`: the length counts after the call.
        if plain.iter().any(|a| matches!(a.value, Av::E(e) if has_call(e))) {
            self.hold_before(&mut plain, &mut ss);
        }
        ss.extend(self.length_check(&list, need, exact.then_some(max), at));
        let len = builtin(Builtin::ListLen, vec![list.clone()], INT, at);
        for i in 0..max {
            let x = if nothing {
                // The length check has stopped the call: these need not have one type.
                let own = self.t.fresh();
                let none = TExpr::new(TK::None, self.t.optional(own), at);
                TExpr::new(TK::Unwrap(none.boxed(), true), own, at)
            } else {
                TExpr::new(TK::Index(list.clone().boxed(), int_lit(i as i128, at).boxed(), true), t, at)
            };
            let value = if i < need {
                Av::T(x)
            } else {
                Av::Maybe(Some(binary(BinOp::Gt, len.clone(), int_lit(i as i128, at))), x)
            };
            plain.push(CallArg { name: None, value });
        }
        if star.is_some() {
            let more = builtin(Builtin::ListSlice, vec![list, int_lit(max as i128, at), int_lit(END, at)], ty, at);
            plain.push(pack(vec![CallArg { name: None, value: Av::Rest(more, true) }]));
        }
        finish(ss, plain, named)
    }

    /// `*args` of a function that was compiled for calls without any values for it.
    fn gets_nothing(&self, list: &TExpr, elem: Ty) -> bool {
        let (TK::Var(v), InstKind::Fn(f)) = (&list.kind, &self.insts[self.cxr().inst.ix()].kind) else { return false };
        self.t.open_var(elem).is_some() && self.d.func(*f).params().iter().any(|p| p.star && p.name.name == self.cxr().vars[v.ix()].name)
    }

    /// `a, b = list` and `a, *b = list`: stops with a ValueError when `n` elements are not there, or more without `*b`.
    pub(super) fn unpack_check(&mut self, list: &TExpr, n: usize, star: bool, span: Span) -> TBlock {
        if star && n == 0 {
            return vec![];
        }
        let len = builtin(Builtin::ListLen, vec![list.clone()], INT, span);
        let stop = |text: TExpr| vec![st(TS::Expr(TExpr::new(TK::Stop(Stop::Value, text.boxed()), NEVER, span)), span)];
        let least = if star { "at least " } else { "" };
        let few = vec![
            str_lit(&format!("not enough values to unpack (expected {least}{n}, got "), span),
            TExpr::new(TK::ToStr(len.clone().boxed()), STR, span),
            str_lit(")", span),
        ];
        let few = TS::If(
            binary(BinOp::Lt, len.clone(), int_lit(n as i128, span)),
            stop(TExpr::new(TK::Concat(few), STR, span)),
            vec![],
        );
        if star {
            return vec![st(few, span)];
        }
        let mut wrong = vec![st(few, span)];
        wrong.extend(stop(str_lit(&format!("too many values to unpack (expected {n})"), span)));
        vec![st(TS::If(binary(BinOp::Ne, len, int_lit(n as i128, span)), wrong, vec![]), span)]
    }

    /// Panics unless `list` has from `min` to `max` elements (`None`: any number above).
    pub(super) fn length_check(&mut self, list: &TExpr, min: usize, max: Option<usize>, span: Span) -> TBlock {
        let len = builtin(Builtin::ListLen, vec![list.clone()], INT, span);
        let n = |v: usize| int_lit(v as i128, span);
        let (bad, text) = match max {
            None if min == 0 => return vec![],
            None => (binary(BinOp::Lt, len.clone(), n(min)), format!("at least {min}")),
            Some(m) if m == min => (binary(BinOp::Ne, len.clone(), n(min)), min.to_string()),
            Some(m) => {
                let few = binary(BinOp::Lt, len.clone(), n(min));
                let many = binary(BinOp::Gt, len.clone(), n(m));
                (if min == 0 { many } else { or(few, many) }, format!("{min} to {m}"))
            }
        };
        let count = TExpr::new(TK::ToStr(len.boxed()), STR, span);
        let msg = TExpr::new(TK::Concat(vec![str_lit(&format!("expected {text} values to unpack, found "), span), count]), STR, span);
        let panic = st(TS::Expr(TExpr::new(TK::Stop(Stop::Type, msg.boxed()), NEVER, span)), span);
        vec![st(TS::If(bad, vec![panic], vec![]), span)]
    }

    /// The part of a list from `lo` that leaves `after` elements at its end.
    pub(super) fn middle(&mut self, list: &TExpr, lo: usize, after: usize, span: Span) -> TExpr {
        let hi = match after {
            0 => int_lit(END, span),
            _ => self.from_end(list, after, span),
        };
        builtin(Builtin::ListSlice, vec![list.clone(), int_lit(lo as i128, span), hi], list.ty, span)
    }

    /// `len(list) - n`
    pub(super) fn from_end(&mut self, list: &TExpr, n: usize, span: Span) -> TExpr {
        let len = builtin(Builtin::ListLen, vec![list.clone()], INT, span);
        binary(BinOp::Sub, len, int_lit(n as i128, span))
    }

    /// `zip(*rows)`: a list with one `tuple[T, ...]` per column; a list of pairs gives a pair of them.
    pub(super) fn zip_star(&mut self, mut args: Vec<CallArg<'a>>, span: Span) -> TExpr {
        let strict = args.iter().position(|a| a.name.is_some_and(|n| &*n.name == "strict")).map(|i| args.remove(i));
        let rows = self.pack(Self::arg_pieces(args), None, span);
        let ty = self.concrete(rows.ty);
        let &TyK::List(row) = self.t.kind_ref(ty) else { return TExpr::error(span) };
        let TyK::Tuple(ts) = self.t.get(row) else {
            let mut args = vec![rows];
            if let Some(a) = strict {
                let x = self.av(&a.value, Some(BOOL));
                args.push(self.coerce(x, BOOL, &Why::Element));
            }
            let steps = self.is_iterator(row);
            return self.prelude_call(if steps { "__columns_step_by_step" } else { "__columns" }, args, span);
        };
        let (s, rows) = self.temp("rows", rows);
        let mut ss = vec![s];
        let mut outs = vec![];
        for t in ts.iter() {
            let list = self.t.list(*t);
            let (s, out) = self.temp("column", TExpr::new(TK::ListLit(vec![]), list, span));
            ss.push(s);
            outs.push(out);
        }
        let Some(src) = self.iter_value(rows) else { return TExpr::error(span) };
        let push = |x: TExpr| {
            let part = |(i, out): (usize, &TExpr)| {
                let f = TExpr::new(TK::TupleField(x.clone().boxed(), i as u32), ts[i], span);
                st(TS::Expr(builtin(Builtin::ListPush, vec![out.clone(), f], UNIT, span)), span)
            };
            st(TS::Block(outs.iter().enumerate().map(part).collect()), span)
        };
        ss.extend(self.for_each(src, row, &push, span));
        let outs = outs.into_iter().map(|o| self.prelude_call("tuple", vec![o], span)).collect();
        block(ss, self.tuple_lit(outs, span))
    }

    /// The text of all arguments of `print` when a list is among them.
    pub(super) fn print_star(&mut self, args: Vec<CallArg<'a>>, sep: TExpr, span: Span) -> TExpr {
        let texts = self.t.list(STR);
        let (s, out) = self.temp("out", TExpr::new(TK::ListLit(vec![]), texts, span));
        let mut ss = vec![s];
        // The texts are made when all values are there, as in `print` without a list.
        let mut values: Vec<(TExpr, bool)> = vec![];
        for a in args {
            values.push(match a.value {
                Av::Rest(xs, _) => (xs, true),
                v => {
                    let x = self.av(&v, None);
                    (self.require_value(x), false)
                }
            });
        }
        let last = values.iter().rposition(|x| self.acts(&x.0) != Acts::No).unwrap_or(0);
        for (i, (x, is_list)) in values.iter_mut().enumerate().take(last + 1) {
            if last == 0 || x.is_literal() || matches!(self.t.kind_ref(x.ty), TyK::Error | TyK::Never) {
                continue;
            }
            let value = std::mem::replace(x, super::calls::nothing(span));
            let value = if *is_list && i < last { self.method_call_typed(value, "copy", vec![], span) } else { value };
            let (s, r) = self.hoist(value, "p");
            ss.extend(s);
            *x = r;
        }
        for (x, is_list) in values {
            let push = |x: TExpr| st(TS::Expr(builtin(Builtin::ListPush, vec![out.clone(), x], UNIT, span)), span);
            if !is_list {
                let x = self.to_str(x);
                ss.push(push(x));
                continue;
            }
            let Some(IterSrc { setup, src: Src::Walk { cond, elem, step, .. }, .. }) = self.iter_value(x) else {
                return TExpr::error(span);
            };
            let x = self.to_str(elem);
            ss.extend(setup);
            ss.push(st(TS::Loop { cond, body: vec![push(x)], step }, span));
        }
        block(ss, builtin(Builtin::StrJoin, vec![sep, out], STR, span))
    }
}

/// `say("You carry:", inv or "nothing")`: the values in front say nothing about the type of such a one.
pub(super) fn is_choice(v: &Av) -> bool {
    matches!(v, Av::E(e) if matches!(e.kind, ExprKind::Cond { .. } | ExprKind::And(..) | ExprKind::Or(..)))
}

fn e_span(v: &Av) -> Span {
    match v {
        Av::E(e) => e.span,
        Av::T(x) | Av::Rest(x, _) | Av::Maybe(_, x) => x.span,
        Av::Pack(_, at) => *at,
    }
}

/// A source without elements; only the statements before it count.
fn nowhere(span: Span) -> Src {
    Src::Walk { cond: boolean(false, span), elem: super::calls::nothing(span), step: vec![], index: None }
}
