//! Python compares and divides whole numbers of any size exactly. A float holds only those up to 2**53, so where ints
//! have 64 bits a larger one goes to the library, which does not round it first.

use super::exprs::*;
use super::*;
use wear_ir::{BinOp as Op2, Builtin, FloatKind, IntKind};

const LARGEST: i128 = 1 << 53;

impl<'a> Checker<'a> {
    /// `for i in range(n)`: no loop has so many rounds that `i` gets beyond 2**53.
    pub(super) fn note_counter(&mut self, var: VarId, start: &TExpr, step: i64) {
        let w = self.cxr().writes();
        let name = &self.cxr().vars[var.ix()].name;
        let only_counts = w.names.get(name) == w.loops.get(name);
        if only_counts && step.abs() <= 16 && matches!(start.kind, TK::Int(n) if n.abs() < 1 << 40) {
            self.cx().counters.insert(var);
        }
    }

    /// How many binary digits the value of `x` has at most
    fn digits(&self, x: &TExpr) -> u32 {
        const COUNT: u32 = 48;
        match &x.kind {
            TK::Int(n) => 128 - n.unsigned_abs().leading_zeros(),
            TK::Builtin(Builtin::ListLen | Builtin::StrLen, _) => COUNT,
            TK::Var(v) if self.cxr().counters.contains(v) => COUNT,
            TK::Binary(Op2::Add | Op2::Sub, a, b) => self.digits(a).max(self.digits(b)) + 1,
            TK::Binary(Op2::Mul, a, b) => self.digits(a) + self.digits(b),
            TK::Binary(Op2::FloorDiv, a, _) => self.digits(a),
            TK::Binary(Op2::Mod, _, b) => self.digits(b),
            _ => match self.t.get(x.ty) {
                TyK::Int(IntKind::I64 | IntKind::U64) => 64,
                TyK::Int(_) => 32,
                _ => 64,
            },
        }
    }

    /// An `int` that a float may not hold
    fn may_be_far(&self, x: &TExpr, kind: &TyK) -> bool {
        matches!(kind, TyK::Int(_)) && self.digits(x) > 53
    }

    fn has_far_ints(&self) -> bool {
        self.target != Target::Js && self.cxr().env.module != crate::modules::PRELUDE
    }

    /// All of them are between -2**53 and 2**53; one test for all costs less than one for each.
    fn are_near(&self, xs: Vec<&TExpr>, span: Span) -> TExpr {
        let op = |op, a: TExpr, b: TExpr, ty| TExpr::new(TK::Binary(op, a.boxed(), b.boxed()), ty, span);
        // `n ^ n >> 63` is `n` or, for a negative number, `-n - 1`.
        let size = |x: &TExpr| op(Op2::BitXor, x.clone(), op(Op2::Shr, x.clone(), int_lit(63, span), INT), INT);
        let sizes = xs.into_iter().map(size).reduce(|a, b| op(Op2::BitOr, a, b, INT));
        sizes.map_or(boolean(true, span), |s| op(Op2::Lt, s, int_lit(LARGEST, span), BOOL))
    }

    /// `a / b` for two ints; `rounded` divides them as floats.
    pub(super) fn exact_ratio(&mut self, a: TExpr, b: TExpr, rounded: impl Fn(&mut Self, TExpr, TExpr) -> TExpr, span: Span) -> TExpr {
        let (ka, kb) = (self.kind(a.ty), self.kind(b.ty));
        let (far_a, far_b) = (self.may_be_far(&a, &ka), self.may_be_far(&b, &kb));
        // A division by a power of two changes no digit.
        let halves = matches!(b.kind, TK::Int(n) if n.unsigned_abs().is_power_of_two());
        let whole = [&ka, &kb].iter().all(|k| matches!(k, TyK::Int(k) if *k != IntKind::U64));
        if !whole || !(far_a || far_b) || halves || !self.has_far_ints() {
            return rounded(self, a, b);
        }
        let (mut ss, a) = self.hoist(a, "a");
        let (more, b) = self.hoist(b, "b");
        ss.extend(more);
        let near = self.are_near([(far_a, &a), (far_b, &b)].into_iter().filter(|x| x.0).map(|x| x.1).collect(), span);
        // The division itself says what is wrong with a zero.
        let zero = binary(Op2::Eq, b.clone(), int_lit(0, span));
        let near = if matches!(b.kind, TK::Int(_)) { near } else { or(near, zero) };
        let far = self.prelude_call("__far_ratio", vec![a.clone(), b.clone()], span);
        let ratio = rounded(self, a, b);
        let ty = ratio.ty;
        block(ss, TExpr::new(TK::Cond(near.boxed(), ratio.boxed(), far.boxed()), ty, span))
    }

    /// `a < b` and the like for an int and a float. None: comparing them as floats is right.
    pub(super) fn exact_compare(&mut self, op: Op2, a: &TExpr, b: &TExpr, ka: &TyK, kb: &TyK, span: Span) -> Option<TExpr> {
        let float = |k: &TyK, x: &TExpr| *k == TyK::Float(FloatKind::F64) && !matches!(x.kind, TK::Float(v) if v.abs() < LARGEST as f64);
        let swap = match (self.has_far_ints(), float(ka, a), float(kb, b)) {
            (true, false, true) if self.may_be_far(a, ka) => false,
            (true, true, false) if self.may_be_far(b, kb) => true,
            _ => return None,
        };
        // `x < n` is `n > x`, but `x` is computed first.
        let (ss, first) = if swap { self.hoist(a.clone(), "x") } else { (vec![], a.clone()) };
        let (n, x) = if swap { (b.clone(), first) } else { (first, b.clone()) };
        let (name, same) = match op {
            Op2::Eq | Op2::Ne => ("__whole_is", None),
            Op2::Lt | Op2::Le => (if swap { "__whole_above" } else { "__whole_below" }, Some(op == Op2::Le)),
            _ => (if swap { "__whole_below" } else { "__whole_above" }, Some(op == Op2::Ge)),
        };
        let mut args = vec![n, x];
        args.extend(same.map(|s| boolean(s, span)));
        let r = self.prelude_call(name, args, span);
        let r = if op == Op2::Ne { not(r) } else { r };
        Some(block(ss, r))
    }
}
