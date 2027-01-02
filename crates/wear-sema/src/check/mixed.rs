//! Loops over a tuple whose elements have different types: `for x in ("a", 1, 2.5)`.
//!
//! The loop counts through the tuple, and its body exists once for every element, with the type of
//! that element. So `break`, `continue` and `else` work as in any other loop.

use super::calls::{Av, CallArg};
use super::exprs::*;
use super::iter::{IterSrc, Src};
use super::spread::Piece;
use super::*;
use wear_ir::BinOp;
use wear_syntax::ast::Expr;

/// Longer tuples would make the program large.
pub const MOST: usize = 16;

/// The element in the source of such a loop: one of `parts`, whose types differ. `run_loop` takes it apart.
fn choice(parts: Vec<TExpr>, i: TExpr, span: Span) -> TExpr {
    let all = TExpr::new(TK::TupleLit(parts), NEVER, span);
    TExpr::new(TK::Index(all.boxed(), i.boxed(), true), NEVER, span)
}

fn parts_of(e: &TExpr) -> Option<(&TExpr, &[TExpr])> {
    let TK::Index(all, i, _) = &e.kind else { return None };
    match &all.kind {
        TK::TupleLit(parts) if all.ty == NEVER => Some((i, parts)),
        _ => None,
    }
}

/// The counter and the number of rounds of the first choice in an element made by `zip` or `enumerate`.
/// All of them count from 0, so they have the same place in every round.
fn find(e: &TExpr) -> Option<(TExpr, usize)> {
    if let Some((i, parts)) = parts_of(e) {
        return Some((i.clone(), parts.len()));
    }
    let TK::TupleLit(xs) = &e.kind else { return None };
    let all: Vec<(TExpr, usize)> = xs.iter().filter_map(find).collect();
    let least = all.iter().map(|a| a.1).min()?;
    all.into_iter().next().map(|(i, _)| (i, least))
}

impl<'a> Checker<'a> {
    pub(super) fn mixed_walk(&mut self, x: TExpr, ts: &[Ty], span: Span) -> Option<IterSrc> {
        let (s1, tuple) = self.temp("t", x);
        let (s2, i) = self.temp("i", int_lit(0, span));
        let part = |(k, t): (usize, &Ty)| TExpr::new(TK::TupleField(tuple.clone().boxed(), k as u32), *t, span);
        let elem = choice(ts.iter().enumerate().map(part).collect(), i.clone(), span);
        let n = int_lit(ts.len() as i128, span);
        let cond = binary(BinOp::Lt, i.clone(), n.clone());
        let next = TStmt { kind: TS::OpAssign(i.clone(), BinOp::Add, int_lit(1, span)), span };
        Some(IterSrc { setup: vec![s1, s2], src: Src::Walk { cond, elem, step: vec![next], index: Some(i) }, len: Some(n) })
    }

    /// `e` in round `k`.
    fn in_round(&mut self, e: &TExpr, k: usize) -> TExpr {
        if let Some((_, parts)) = parts_of(e) {
            return parts[k].clone();
        }
        match &e.kind {
            TK::TupleLit(xs) if find(e).is_some() => {
                let xs: Vec<TExpr> = xs.iter().map(|x| self.in_round(x, k)).collect();
                self.tuple_lit(xs, e.span)
            }
            _ => e.clone(),
        }
    }

    /// The body of a loop whose elements have different types, if they do.
    pub(super) fn mixed_body(&mut self, target: &'a Expr, elem: &TExpr, body: &mut dyn FnMut(&mut Self) -> TBlock, span: Span) -> Option<TBlock> {
        let (i, rounds) = find(elem)?;
        let start = self.cxr().flow.clone();
        let mut end: Option<Flow> = None;
        let mut arms = vec![];
        for k in 0..rounds {
            self.cx().flow = start.clone();
            self.frame().scopes.push(HashMap::default());
            let mut b = vec![];
            let x = self.in_round(elem, k);
            self.bind_target(target, x, &mut b);
            b.extend(body(self));
            self.frame().scopes.pop();
            let now = std::mem::take(self.flow());
            end = Some(match end {
                Some(e) => e.join(now),
                None => now,
            });
            arms.push(b);
        }
        self.cx().flow = end.unwrap_or(start);
        let mut arms = arms.into_iter().enumerate().rev();
        let last = arms.next().map(|a| a.1).unwrap_or_default();
        let one = |rest: TBlock, (k, b): (usize, TBlock)| {
            let test = binary(BinOp::Eq, i.clone(), int_lit(k as i128, span));
            vec![TStmt { kind: TS::If(test, b, rest), span }]
        };
        Some(arms.fold(last, one))
    }

    /// `f(1, "a")` with `def f(*args)`: the tuple `(1, "a")` if the values have different types or
    /// if their number matters (`counted`). Otherwise `items` has the checked values.
    pub(super) fn pack_mixed(&mut self, items: &mut [Piece<'a>], counted: bool, span: Span) -> Option<TExpr> {
        let (mut xs, mut common, mut mixed) = (vec![], None, false);
        if items.is_empty() || !items.iter().all(|p| matches!(p, Piece::One(_))) {
            return None;
        }
        for p in items.iter() {
            let Piece::One(v) = p else { continue };
            let any = if let Av::E(e) = v { self.any_part(e) } else { None };
            let x = self.av(v, any.or(common.filter(|_| !mixed && !super::spread::is_choice(v))));
            if let Av::E(e) = v {
                self.in_table(span, |s| s.note_part(e, x.ty));
            }
            let x = self.require_value(x);
            if matches!(x.kind, TK::Error) {
                return Some(x);
            }
            common = match common {
                // Looking for a common type would make `[1] * 2` a list of floats if there is one beside it.
                _ if counted => None,
                None => Some(x.ty),
                Some(c) => self.join_types(c, x.ty).or_else(|| {
                    mixed = true;
                    common
                }),
            };
            xs.push(x);
        }
        if !mixed && !counted {
            items.iter_mut().zip(xs).for_each(|(p, x)| *p = Piece::One(Av::T(x)));
            return None;
        }
        let x = self.tuple_lit(xs, span);
        let ty = self.settle(x.ty);
        Some(TExpr { ty, ..x })
    }

    /// `map(str, row)` where the elements of `row` have different types.
    pub(super) fn map_mixed(&mut self, args: &mut [CallArg<'a>], span: Span) -> Option<TExpr> {
        let [CallArg { name: None, value: Av::E(f) }, CallArg { name: None, value: Av::E(xs) }] = args else { return None };
        let ast::ExprKind::Name(n) = &f.kind else { return None };
        let to_text = matches!(self.resolve(n), Res::Entry(e) if e.var.is_none() && matches!(e.builtin, Some(Bi::Str | Bi::Repr)));
        if !to_text {
            return None;
        }
        let own = matches!(self.resolve(n), Res::Entry(e) if e.builtin == Some(Bi::Repr));
        let x = self.value(xs, None);
        let ty = self.concrete(x.ty);
        let TyK::Tuple(ts) = self.t.get(ty) else {
            args[1].value = Av::T(x);
            return None;
        };
        let (s, t) = self.temp("t", x);
        let mut out = vec![];
        for (k, ty) in ts.iter().enumerate() {
            let part = TExpr::new(TK::TupleField(t.clone().boxed(), k as u32), *ty, span);
            out.push(if own { self.repr_of(part, span) } else { self.to_str(part) });
        }
        let list = self.t.list(STR);
        Some(block(vec![s], TExpr::new(TK::ListLit(out), list, span)))
    }
}
