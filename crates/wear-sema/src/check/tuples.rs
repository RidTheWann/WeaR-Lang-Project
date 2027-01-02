//! Tuples of two kinds: `(A, B)`, whose length the compiler knows, and `tuple[T, ...]`, the library
//! struct `__Tuple`. A `NamedTuple` is a struct that turns into the first kind where it has to.

use super::exprs::*;
use super::infer::Why;
use super::iter::{IterSrc, Src};
use super::*;
use wear_ir::{BinOp as Op2, Builtin, IntKind};
use wear_syntax::ast::BinOp;

/// Longer ones are built as a list first.
const MAX_PARTS: usize = 64;

impl<'a> Checker<'a> {
    /// The element type of `tuple[T, ...]`.
    pub(super) fn long_tuple(&self, ty: Ty) -> Option<Ty> {
        match self.t.get(ty) {
            TyK::Nom(d, ts) if self.d.scopes[0].get("__Tuple").and_then(|e| e.ty) == Some(d) => ts.first().copied(),
            _ => None,
        }
    }

    /// `tuple[T, ...]`
    pub(super) fn long_type(&mut self, elem: Ty) -> Option<Ty> {
        let d = self.d.scopes[0].get("__Tuple").and_then(|e| e.ty)?;
        Some(self.t.mk(TyK::Nom(d, Rc::from([elem]))))
    }

    pub(super) fn is_named_tuple(&mut self, ty: Ty) -> bool {
        matches!(self.t.kind_ref(ty), TyK::Nom(..)) && self.find_method(ty, "__tuple__", Some(0)).is_some()
    }

    /// A `NamedTuple` as an ordinary tuple.
    pub(super) fn plain_tuple(&mut self, x: TExpr) -> TExpr {
        let span = x.span;
        if self.is_named_tuple(x.ty) { self.method_call_typed(x, "__tuple__", vec![], span) } else { x }
    }

    /// The type that all parts of a tuple fit.
    pub(super) fn part_type(&mut self, ts: &[Ty]) -> Option<Ty> {
        let mut parts = ts.iter().copied();
        let first = parts.next()?;
        parts.try_fold(first, |t, u| self.join_types(t, u))
    }

    /// `(1,)` and `(1, 2)` meet: the length is not part of the type any more.
    pub(super) fn join_lengths(&mut self, a: Ty, b: Ty) -> Option<Ty> {
        let (TyK::Tuple(x), TyK::Tuple(y)) = (self.t.get(a), self.t.get(b)) else { return None };
        if x.len() == y.len() {
            return None;
        }
        let elem = self.part_type(&[&x[..], &y[..]].concat())?;
        self.long_type(elem)
    }

    pub(super) fn all_fit(&mut self, ts: &[Ty], elem: Ty) -> bool {
        let same = |c: &mut Self, t: Ty| match (c.t.get(t), c.t.get(elem)) {
            (TyK::Int(_), TyK::Int(_) | TyK::Float(_)) | (TyK::Float(_), TyK::Float(_)) => true,
            (TyK::Nom(..), TyK::Str | TyK::Int(_)) => c.is_plain_enum(t),
            (TyK::Int(_) | TyK::Float(_), _) if c.t.open_lit(elem) => true,
            (_, TyK::Int(_) | TyK::Float(_)) if c.t.open_lit(t) => true,
            (TyK::Tuple(ts), TyK::Nom(..)) => c.long_tuple(elem).is_some_and(|e| c.all_fit(&ts, e)),
            // The type of `16` may still become a float, but not a str.
            (a, b) => a == b || c.t.has_vars(elem) && (c.t.open_lit(t) || !c.t.open_lit(elem)) || c.t.open_var(t).is_some(),
        };
        !ts.is_empty() && ts.iter().all(|t| same(self, *t))
    }

    /// The parts of a tuple as a list.
    pub(super) fn tuple_items(&mut self, x: TExpr, ts: &[Ty], elem: Ty) -> TExpr {
        let span = x.span;
        let (out, items) = self.split_tuple(x, ts);
        let items = items.into_iter().map(|i| self.coerce(i, elem, &Why::Element)).collect();
        let ty = self.t.list(elem);
        block(out, TExpr::new(TK::ListLit(items), ty, span))
    }

    /// The parts of a `tuple[T, ...]` as a list of another type.
    pub(super) fn long_items(&mut self, x: TExpr, elem: Ty) -> TExpr {
        let span = x.span;
        let ty = self.t.list(elem);
        let (s, out) = self.temp("items", TExpr::new(TK::ListLit(vec![]), ty, span));
        let Some(IterSrc { setup, src: Src::Walk { cond, elem: part, step, .. }, .. }) = self.iter_value(x) else { return TExpr::error(span) };
        let part = self.coerce(part, elem, &Why::Element);
        let push = TStmt { kind: TS::Expr(builtin(Builtin::ListPush, vec![out.clone(), part], UNIT, span)), span };
        let walk = TStmt { kind: TS::Loop { cond, body: vec![push], step }, span };
        block([s].into_iter().chain(setup).chain([walk]).collect(), out)
    }

    /// The parts of a tuple as separate values, after statements that compute them.
    fn split_tuple(&mut self, x: TExpr, ts: &[Ty]) -> (TBlock, Vec<TExpr>) {
        if let TK::TupleLit(items) = x.kind {
            let mut out = vec![];
            let items = items.into_iter().map(|i| {
                let (s, r) = self.hoist(i, "p");
                out.extend(s);
                r
            });
            let items = items.collect();
            return (out, items);
        }
        let span = x.span;
        let (s, r) = self.temp("t", x);
        (vec![s], ts.iter().enumerate().map(|(i, t)| TExpr::new(TK::TupleField(r.clone().boxed(), i as u32), *t, span)).collect())
    }

    pub(super) fn tuple_lit(&mut self, items: Vec<TExpr>, span: Span) -> TExpr {
        let ty = self.t.tuple(items.iter().map(|i| i.ty).collect());
        TExpr::new(TK::TupleLit(items), ty, span)
    }

    /// A tuple with parts of one type as `tuple[T, ...]`.
    fn to_long(&mut self, x: TExpr) -> Option<TExpr> {
        let ty = self.concrete(x.ty);
        let TyK::Tuple(ts) = self.t.get(ty) else { return None };
        let elem = self.part_type(&ts)?;
        let long = self.long_type(elem)?;
        Some(self.coerce(TExpr { ty, ..x }, long, &Why::Value))
    }

    /// `(1, 2) + (3,)` and `(0,) * n`; `Err` gives the operands back if this is something else.
    pub(super) fn tuple_binary(&mut self, op: BinOp, a: TExpr, b: TExpr, span: Span) -> Result<TExpr, (TExpr, TExpr)> {
        if !matches!(op, BinOp::Add | BinOp::Mul) {
            return Err((a, b));
        }
        let (a, b) = (self.plain_tuple(a), self.plain_tuple(b));
        // The type of a literal is still open.
        let kind = |c: &Self, x: &TExpr| if x.is_literal_int() { TyK::Int(IntKind::I64) } else { c.t.get(x.ty) };
        let (ta, tb) = (kind(self, &a), kind(self, &b));
        match (op, &ta, &tb) {
            (BinOp::Add, TyK::Tuple(x), TyK::Tuple(y)) if x.len() + y.len() <= MAX_PARTS => {
                let (mut out, mut items) = self.split_tuple(a, x);
                let (more, rest) = self.split_tuple(b, y);
                out.extend(more);
                items.extend(rest);
                let r = self.tuple_lit(items, span);
                Ok(block(out, r))
            }
            (BinOp::Add, TyK::Tuple(_), TyK::Nom(..)) if self.long_tuple(b.ty).is_some() => {
                let long = self.join_types(a.ty, b.ty).unwrap_or(b.ty);
                let a = self.coerce(a, long, &Why::Value);
                Ok(self.method_call_typed(a, "__add__", vec![b], span))
            }
            (BinOp::Mul, TyK::Int(_), TyK::Tuple(_) | TyK::Nom(..)) if matches!(tb, TyK::Tuple(_)) || self.long_tuple(b.ty).is_some() => {
                let (s, n) = self.hoist(a, "n");
                let r = self.tuple_binary(op, b, n, span)?;
                Ok(block(s, r))
            }
            (BinOp::Mul, TyK::Tuple(ts), TyK::Int(_)) => {
                if let TK::Int(n) = b.kind {
                    if n >= 1 && n * ts.len() as i128 <= MAX_PARTS as i128 {
                        let (out, items) = self.split_tuple(a, ts);
                        let all = (0..n).flat_map(|_| items.iter().cloned()).collect();
                        let r = self.tuple_lit(all, span);
                        return Ok(block(out, r));
                    }
                }
                match self.to_long(a.clone()) {
                    Some(a) => {
                        let n = self.coerce(b, INT, &Why::Value);
                        Ok(self.method_call_typed(a, "__mul__", vec![n], span))
                    }
                    None => Err((a, b)),
                }
            }
            (BinOp::Mul, TyK::Nom(..), TyK::Int(_)) if self.long_tuple(a.ty).is_some() => {
                let n = self.coerce(b, INT, &Why::Value);
                Ok(self.method_call_typed(a, "__mul__", vec![n], span))
            }
            _ => Err((a, b)),
        }
    }

    /// `t[i]` where only the running program knows `i`: all parts must have one type.
    pub(super) fn tuple_index(&mut self, o: TExpr, ts: &[Ty], i: TExpr, span: Span) -> Option<TExpr> {
        let elem = self.part_type(ts)?;
        let elem = self.settle(elem);
        let (mut out, items) = self.split_tuple(o, ts);
        let items: Vec<TExpr> = items.into_iter().map(|x| self.coerce(x, elem, &Why::Element)).collect();
        let (s, i) = self.hoist(i, "i");
        out.extend(s);
        let n = items.len() as i128;
        let (low, high) = (binary(Op2::Lt, i.clone(), int_lit(-n, span)), binary(Op2::Ge, i.clone(), int_lit(n, span)));
        let test = and(TExpr::new(TK::Raises(Stop::Index), BOOL, span), or(low, high));
        let text = str_lit("tuple index out of range", span);
        let stop = TStmt { kind: TS::Expr(TExpr::new(TK::Stop(Stop::Index, text.boxed()), NEVER, span)), span };
        out.push(TStmt { kind: TS::If(test, vec![stop], vec![]), span });
        let list = self.t.list(elem);
        // Reached only by an index that is out of range, or if there are too many parts to test.
        let all = TExpr::new(TK::ListLit(items.clone()), list, span);
        let mut r = TExpr::new(TK::Index(all.boxed(), i.clone().boxed(), false), elem, span);
        if n <= 8 {
            for (k, x) in items.into_iter().enumerate().rev() {
                let is = |v: i128| binary(Op2::Eq, i.clone(), int_lit(v, span));
                let test = or(is(k as i128), is(k as i128 - n));
                r = TExpr::new(TK::Cond(test.boxed(), x.boxed(), r.boxed()), elem, span);
            }
        }
        Some(block(out, r))
    }

    /// `t[a:b:c]`: a tuple of known length if the bounds are literals.
    pub(super) fn tuple_slice(&mut self, o: TExpr, ts: &[Ty], bounds: Vec<TExpr>, span: Span) -> Option<TExpr> {
        let known: Option<Vec<Option<i128>>> = bounds
            .iter()
            .map(|b| match &b.kind {
                TK::None => Some(None),
                TK::Some(x) => if let TK::Int(v) = x.kind { Some(Some(v)) } else { None },
                _ => None,
            })
            .collect();
        if let Some([lo, hi, step]) = known.as_deref() {
            let (n, step) = (ts.len() as i128, step.unwrap_or(1));
            if step != 0 {
                let (least, most) = if step > 0 { (0, n) } else { (-1, n - 1) };
                let fit = |v: Option<i128>, missing: i128| v.map_or(missing, |v| if v < 0 { v + n } else { v }.clamp(least, most));
                let (first, end) = if step > 0 { (fit(*lo, 0), fit(*hi, n)) } else { (fit(*lo, n - 1), fit(*hi, -1)) };
                let mut at = first;
                let mut picked = vec![];
                while if step > 0 { at < end } else { at > end } {
                    picked.push(at as usize);
                    at += step;
                }
                let (out, items) = self.split_tuple(o, ts);
                if picked.is_empty() {
                    let elem = self.part_type(ts).unwrap_or(INT);
                    let long = self.long_type(elem)?;
                    let r = self.empty_tuple(long, span);
                    return Some(block(out, r));
                }
                let r = self.tuple_lit(picked.into_iter().map(|i| items[i].clone()).collect(), span);
                return Some(block(out, r));
            }
        }
        let long = self.to_long(o)?;
        Some(self.method_call_typed(long, "__slice__", bounds, span))
    }

    /// The tuple whose method `name` is called: `t.index(x)`, `t.count(x)`, `len(point)`.
    pub(super) fn tuple_method(&mut self, o: TExpr, name: &str) -> Option<TExpr> {
        if !matches!(name, "index" | "count" | "__len__") {
            return None;
        }
        let named = self.is_named_tuple(o.ty);
        let o = self.plain_tuple(o);
        if name == "__len__" {
            return named.then_some(o);
        }
        matches!((name, self.t.get(o.ty)), ("index" | "count", TyK::Tuple(_))).then(|| self.to_long(o)).flatten()
    }

    /// `()`; `ty` is some `tuple[T, ...]`.
    pub(super) fn empty_tuple(&mut self, ty: Ty, span: Span) -> TExpr {
        let items = self.fields(ty)[0].1;
        TExpr::new(TK::StructLit(vec![TExpr::new(TK::ListLit(vec![]), items, span)]), ty, span)
    }
}

/// `(x, y)[i]` with a mixed tuple.
pub(super) fn need_literal_index(span: Span) -> Diag {
    Diag::error(span, "the index of a tuple must be a literal number", "indeks tuple harus berupa angka literal").help(
        "its elements have different types, so the type of the result depends on the index",
        "tipe elemen-elemennya berbeda, jadi tipe hasilnya bergantung pada indeksnya",
    )
}
