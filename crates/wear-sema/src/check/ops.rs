//! Operators.

use super::calls::{Av, CallArg};
use super::spread::Piece;
use super::exprs::*;
use super::expected::Raised;
use super::*;
use wear_ir::{BinOp as Op2, Builtin, FloatKind, IntKind, UnOp};
use wear_syntax::ast::{BinOp, CmpOp, Expr, ExprKind};

pub(super) fn op_name(op: BinOp) -> (&'static str, &'static str, &'static str) {
    match op {
        BinOp::Add => ("+", "__add__", "__radd__"),
        BinOp::Sub => ("-", "__sub__", "__rsub__"),
        BinOp::Mul => ("*", "__mul__", "__rmul__"),
        BinOp::Div => ("/", "__div__", "__rdiv__"),
        BinOp::FloorDiv => ("div", "__floordiv__", "__rfloordiv__"),
        BinOp::Mod => ("%", "__mod__", "__rmod__"),
        BinOp::Pow => ("**", "__pow__", "__rpow__"),
        BinOp::BitAnd => ("&", "__and__", "__rand__"),
        BinOp::BitOr => ("|", "__or__", "__ror__"),
        BinOp::BitXor => ("^", "__xor__", "__rxor__"),
        BinOp::Shl => ("<<", "__lshift__", "__rlshift__"),
        BinOp::Shr => (">>", "__rshift__", "__rrshift__"),
    }
}

/// `d.keys()`, `d.items()`, `d.values()`
fn view_name(e: &Expr) -> Option<&'static str> {
    let ExprKind::Call { callee, args } = &e.kind else { return None };
    match &callee.kind {
        ExprKind::Attr { name, optional: false, .. } if args.is_empty() => ["keys", "items", "values"].into_iter().find(|n| **n == *name.name),
        _ => None,
    }
}

pub fn machine_op(op: BinOp) -> Option<Op2> {
    Some(match op {
        BinOp::Add => Op2::Add,
        BinOp::Sub => Op2::Sub,
        BinOp::Mul => Op2::Mul,
        BinOp::Div => Op2::Div,
        BinOp::FloorDiv => Op2::FloorDiv,
        BinOp::Mod => Op2::Mod,
        BinOp::BitAnd => Op2::BitAnd,
        BinOp::BitOr => Op2::BitOr,
        BinOp::BitXor => Op2::BitXor,
        BinOp::Shl => Op2::Shl,
        BinOp::Shr => Op2::Shr,
        BinOp::Pow => return None,
    })
}

/// Value of an operation on two int literals, if it is one that cannot fail at run time.
fn fold(op: BinOp, a: i128, b: i128) -> Option<i128> {
    let v = match op {
        BinOp::Add => a + b,
        BinOp::Sub => a - b,
        BinOp::Mul => a.checked_mul(b)?,
        BinOp::FloorDiv if b != 0 => a.div_euclid(b) - i128::from(b < 0 && a.rem_euclid(b) != 0),
        BinOp::Mod if b != 0 => {
            let r = a % b;
            if r != 0 && (r < 0) != (b < 0) { r + b } else { r }
        }
        BinOp::BitAnd => a & b,
        BinOp::BitOr => a | b,
        BinOp::BitXor => a ^ b,
        BinOp::Shl if (0..63).contains(&b) => a.checked_mul(1 << b)?,
        BinOp::Shr if (0..64).contains(&b) => a >> b,
        BinOp::Pow if (0..64).contains(&b) => a.checked_pow(b as u32)?,
        _ => return None,
    };
    (i64::MIN as i128..=i64::MAX as i128).contains(&v).then_some(v)
}

fn orders(op: CmpOp) -> bool {
    matches!(op, CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge)
}

impl<'a> Checker<'a> {
    /// A member of `class Level(IntEnum)` can stand where a number is needed.
    pub(super) fn is_plain_enum(&mut self, ty: Ty) -> bool {
        // `kind` would fix the type of a literal.
        matches!(self.t.kind_ref(ty), &TyK::Nom(d, _) if self.d.ty(d).kind != TypeKind::Class) && self.find_method(ty, "__plain__", Some(0)).is_some()
    }

    pub(super) fn plain_value(&mut self, x: TExpr) -> TExpr {
        let span = x.span;
        if self.is_plain_enum(x.ty) { self.method_call_typed(x, "__plain__", vec![], span) } else { x }
    }

    /// `-sum(x.price for x in cart)` with floats: 0.0 and not -0.0 if the cart is empty.
    fn minus_sum(&mut self, a: &'a Expr, span: Span) -> Option<TExpr> {
        let ExprKind::Call { callee, args } = &a.kind else { return None };
        let (ExprKind::Name(n), [ast::Arg { name: None, value }]) = (&callee.kind, &args[..]) else { return None };
        if &**n != "sum" || matches!(value.kind, ExprKind::Star(_)) {
            return None;
        }
        let Res::Entry(en) = self.resolve(n) else { return None };
        en.funcs.first().filter(|f| self.d.func(**f).module == crate::modules::PRELUDE)?;
        let before = self.moment();
        let x = self.value(value, None);
        let elem = match self.t.get(self.t.shallow(x.ty)) {
            TyK::List(t) | TyK::Set(t) => Some(t),
            _ => self.iter_elem(x.ty),
        };
        if elem.is_some_and(|t| self.t.shallow(t) == FLOAT) {
            return Some(self.prelude_call("__minus_sum", vec![x], span));
        }
        self.go_back(&before);
        None
    }

    pub fn unary(&mut self, op: ast::UnOp, a: &'a Expr, want: Option<Ty>, span: Span) -> TExpr {
        if let (ast::UnOp::Neg, ExprKind::Int(v)) = (op, &a.kind) {
            return self.int_literal(-(*v as i128), want, span);
        }
        if let (ast::UnOp::Neg, Some(x)) = (op, self.minus_sum(a, span)) {
            return x;
        }
        let x = self.value(a, want.filter(|w| matches!(self.t.kind_ref(*w), TyK::Int(_) | TyK::Float(_))));
        let x = self.hoped_value(x);
        if self.is_mistake(&x) {
            return x;
        }
        let sign = match op {
            ast::UnOp::Neg => "-",
            ast::UnOp::Pos => "+",
            ast::UnOp::BitNot => "~",
        };
        let x = self.needed(x, Use::Other(format!("bad operand type for unary {sign}: 'NoneType'")));
        let k = if self.t.open_lit(x.ty) && x.is_literal_int() { TyK::Int(IntKind::I64) } else { self.kind(x.ty) };
        let ty = x.ty;
        match (op, &k) {
            (_, TyK::Error) => TExpr::error(span),
            (_, TyK::Never) => x,
            (ast::UnOp::Pos, TyK::Int(_) | TyK::Float(_)) => TExpr { span, ..x },
            (ast::UnOp::Neg, TyK::Int(k)) => {
                if let TK::Int(v) = x.kind {
                    return TExpr::new(TK::Int(-v), ty, span);
                }
                if !k.signed() {
                    let n = k.name();
                    self.diag(
                        Diag::error(span, format!("`{n}` has no negative values"), format!("`{n}` tidak punya nilai negatif"))
                            .help("convert it first: `-int(x)`", "ubah dulu: `-int(x)`"),
                    );
                    return TExpr::error(span);
                }
                TExpr::new(TK::Unary(UnOp::Neg, x.boxed()), ty, span)
            }
            (ast::UnOp::Neg, TyK::Float(_)) => match x.kind {
                TK::Float(v) => TExpr::new(TK::Float(-v), ty, span),
                _ => TExpr::new(TK::Unary(UnOp::Neg, x.boxed()), ty, span),
            },
            (ast::UnOp::BitNot, TyK::Int(k)) => match x.kind {
                TK::Int(v) => TExpr::new(TK::Int(if k.signed() { !v } else { (*k).max() - v }), ty, span),
                _ => TExpr::new(TK::Unary(UnOp::BitNot, x.boxed()), ty, span),
            },
            _ => {
                let (sign, method) = match op {
                    ast::UnOp::Neg => ("-", "__neg__"),
                    ast::UnOp::Pos => ("+", "__pos__"),
                    ast::UnOp::BitNot => ("~", "__invert__"),
                };
                if self.find_method(ty, method, Some(0)).is_some() {
                    return self.method_call_typed(x, method, vec![], span);
                }
                let number = match k {
                    TyK::Bool => self.cast(x.clone(), INT),
                    _ => self.plain_value(x.clone()),
                };
                if matches!(self.kind(number.ty), TyK::Int(_)) {
                    let op = match op {
                        ast::UnOp::Neg => UnOp::Neg,
                        ast::UnOp::Pos => return number,
                        ast::UnOp::BitNot => UnOp::BitNot,
                    };
                    let ty = number.ty;
                    return TExpr::new(TK::Unary(op, number.boxed()), ty, span);
                }
                if matches!(k, TyK::Var(_)) {
                    self.unknown_type(&x);
                    return TExpr::error(span);
                }
                let shown = self.show(ty);
                let d = Diag::error(
                    span,
                    format!("`{sign}` does not work on `{shown}`"),
                    format!("`{sign}` tidak bisa dipakai pada `{shown}`"),
                );
                let d = self.optional_help(d, &k);
                if matches!(k, TyK::Optional(_)) {
                    self.diag(d);
                    return TExpr::error(span);
                }
                let text = format!("bad operand type for unary {sign}: '{}'", self.python_name(ty));
                self.mistake_with(vec![x], Raised::Type, text, d, span)
            }
        }
    }

    fn optional_help(&self, d: Diag, k: &TyK) -> Diag {
        match k {
            TyK::Optional(_) => d.help(
                "the value may be none: test it with `if x is not none`, or use `x ?? default` or `x!`",
                "nilainya mungkin kosong: periksa dengan `if x is not none`, atau pakai `x ?? bawaan` atau `x!`",
            ),
            _ => d,
        }
    }

    /// Brings two numbers to a common type.
    fn numeric_pair(&mut self, a: TExpr, b: TExpr) -> Result<(TExpr, TExpr), (TExpr, TExpr)> {
        match self.join_types(a.ty, b.ty) {
            Some(t) => {
                let a = self.coerce(a, t, &Why::Value);
                let b = self.coerce(b, t, &Why::Value);
                Ok((a, b))
            }
            None => Err((a, b)),
        }
    }

    /// `self.pay + sum(p.total() for p in self.staff)` in `total` itself: while something in one
    /// side is put off, the type of the other one is a good guess for the result.
    fn half_known(&mut self, op: BinOp, sides: [&TyK; 2], span: Span) -> TExpr {
        let known = sides.into_iter().find(|k| matches!(k, TyK::Int(IntKind::I64) | TyK::Float(_) | TyK::Str | TyK::List(_)));
        let same = matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul);
        let mut x = TExpr::error(span);
        if let (Some(k), true, true) = (known, same, self.t.loose) {
            let ty = self.t.mk(k.clone());
            x.ty = self.t.guessed(ty);
        }
        x
    }

    /// `set(path) - {start}` where `start` may be none: the elements of both sides get one type.
    fn sets_with_none(&mut self, op: BinOp, a: TExpr, b: TExpr) -> (TExpr, TExpr) {
        if !matches!(op, BinOp::Sub | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor) || self.strict {
            return (a, b);
        }
        let (TyK::Set(x), TyK::Set(y)) = (self.t.get(a.ty), self.t.get(b.ty)) else { return (a, b) };
        let kinds = (self.t.get(x), self.t.get(y));
        let mut same = |t: Ty, u: Ty| self.t.zonk(t) == self.t.zonk(u);
        let (left, right) = match kinds {
            (TyK::Optional(t), k) if !matches!(k, TyK::Optional(_)) && same(t, y) => (true, false),
            (k, TyK::Optional(t)) if !matches!(k, TyK::Optional(_)) && same(x, t) => (false, true),
            _ => return (a, b),
        };
        // Without none where it changes nothing, else with it.
        let without = op == BinOp::BitAnd || op == BinOp::Sub && right;
        let f = if without { "__set_without_none" } else { "__set_with_none" };
        if left == without {
            let span = a.span;
            (self.prelude_call(f, vec![a], span), b)
        } else {
            // The left side is evaluated first in any case: the helper only copies the right one.
            let span = b.span;
            (a, self.prelude_call(f, vec![b], span))
        }
    }

    pub fn binary(&mut self, op: BinOp, a: TExpr, b: TExpr, span: Span) -> TExpr {
        let (a, b) = (self.hoped_value(a), self.hoped_value(b));
        if self.is_mistake(&a) || self.is_mistake(&b) {
            return if self.is_mistake(&a) { a } else { block(vec![TStmt { span: a.span, kind: TS::Expr(a) }], b) };
        }
        if let Some(x) = self.text_and_any(op, &a, &b, span) {
            return x;
        }
        let (a, b) = self.json_operand(op, a, b);
        let (a, b) = self.sets_with_none(op, a, b);
        let (la, lb) = (a.is_literal_int() && self.t.open_lit(a.ty), b.is_literal_int() && self.t.open_lit(b.ty));
        let mut ka = if la { TyK::Int(IntKind::I64) } else { self.kind(a.ty) };
        let mut kb = if lb { TyK::Int(IntKind::I64) } else { self.kind(b.ty) };
        if ka == TyK::Error || kb == TyK::Error {
            return self.half_known(op, [&ka, &kb], span);
        }
        if op == BinOp::Add {
            // `text + rest(...)` in a recursive function: the unknown side must be the same.
            let known = |k: &TyK| matches!(k, TyK::Str | TyK::List(_));
            if (known(&ka) && matches!(kb, TyK::Var(_))) || (known(&kb) && matches!(ka, TyK::Var(_))) {
                self.t.unify(a.ty, b.ty);
                (ka, kb) = (self.kind(a.ty), self.kind(b.ty));
            }
        }
        if ka == TyK::Never || kb == TyK::Never {
            let bad = if ka == TyK::Never { &a } else { &b };
            self.err(bad.span, "this expression never gives a value", "ekspresi ini tidak pernah menghasilkan nilai");
            return TExpr::error(span);
        }
        for (k, x) in [(&ka, &a), (&kb, &b)] {
            if matches!(k, TyK::Var(_)) {
                self.unknown_type(x);
                // `return f(n - 1) + 1` never gets anywhere.
                let endless = matches!(x.kind, TK::Call(i, _) | TK::CallMethod(i, _) if !self.is_std_inst(&self.insts[i.ix()]));
                return if endless { TExpr::error(span) } else { self.half_known(op, [&ka, &kb], span) };
            }
        }
        let (_, method, other) = op_name(op);
        // `stack + [1]` for `class Stack(list)`: the list inside knows how, unless the class does.
        if matches!(ka, TyK::Nom(..)) || matches!(kb, TyK::Nom(..)) {
            let own = [(&ka, a.ty, method), (&kb, b.ty, other)].map(|(k, t, m)| matches!(k, TyK::Nom(..)) && self.find_method(t, m, Some(1)).is_some());
            let holds = [self.container_in(a.ty).is_some(), self.container_in(b.ty).is_some()];
            if own == [false; 2] && holds != [false; 2] {
                let a = if holds[0] { self.method_call_typed(a, "__held__", vec![], span) } else { a };
                let b = if holds[1] { self.method_call_typed(b, "__held__", vec![], span) } else { b };
                return self.binary(op, a, b, span);
            }
        }
        let mut enums = false;
        for x in [&a, &b] {
            enums |= self.is_plain_enum(x.ty) && self.find_method(x.ty, method, Some(1)).is_none();
        }
        if enums && (op == BinOp::Mul || !matches!((&ka, &kb), (TyK::List(_), _) | (_, TyK::List(_)))) {
            let (a, b) = (self.plain_value(a), self.plain_value(b));
            return self.binary(op, a, b, span);
        }
        if matches!(ka, TyK::Nom(..)) && self.is_json(a.ty) || matches!(kb, TyK::Nom(..)) && self.is_json(b.ty) {
            if let Some(x) = self.thing_binary(op, &a, &b, span) {
                return x;
            }
        }
        let number = |k: &TyK| matches!(k, TyK::Int(_) | TyK::Float(_));
        if number(&ka) && number(&kb) {
            return self.arithmetic(op, a, b, &ka, &kb, span);
        }
        let counting = matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod | BinOp::Pow);
        if counting && (ka == TyK::Bool || kb == TyK::Bool) {
            // `count += x > 3`, `"  " * nested`: true is 1, as in Python.
            let counts = |k: &TyK| number(k) || *k == TyK::Bool || (op == BinOp::Mul && matches!(k, TyK::Str | TyK::List(_)));
            if counts(&ka) && counts(&kb) {
                let a = if ka == TyK::Bool { self.cast(a, INT) } else { a };
                let b = if kb == TyK::Bool { self.cast(b, INT) } else { b };
                return self.binary(op, a, b, span);
            }
        }
        if matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr) && (ka == TyK::Bool || kb == TyK::Bool) {
            // `ok &= test()`: both sides are computed.
            let counts = |k: &TyK| matches!(k, TyK::Int(_) | TyK::Bool);
            if counts(&ka) && counts(&kb) {
                let logic = ka == kb && !matches!(op, BinOp::Shl | BinOp::Shr);
                let a = if ka == TyK::Bool { self.cast(a, INT) } else { a };
                let b = if kb == TyK::Bool { self.cast(b, INT) } else { b };
                let x = self.binary(op, a, b, span);
                return if logic { binary(Op2::Ne, x, int_lit(0, span)) } else { x };
            }
        }
        let texty = |k: &TyK| matches!(k, TyK::Str | TyK::Int(_) | TyK::Float(_) | TyK::Bool);
        if op == BinOp::Add && (ka == TyK::Str || kb == TyK::Str) && texty(&ka) && texty(&kb) {
            let (x, y) = (self.to_str(a), self.to_str(b));
            let mut parts = vec![];
            for e in [x, y] {
                match e.kind {
                    TK::Concat(ps) => parts.extend(ps),
                    _ => parts.push(e),
                }
            }
            return TExpr::new(TK::Concat(parts), STR, span);
        }
        if op == BinOp::Mul {
            // `"ab" * 3`, `3 * [0]`
            let seq = |k: &TyK| matches!(k, TyK::Str | TyK::List(_));
            let whole = |k: &TyK| matches!(k, TyK::Int(_));
            if (seq(&ka) && whole(&kb)) || (whole(&ka) && seq(&kb)) {
                let swapped = whole(&ka);
                let (kind, ty) = if swapped { (kb, b.ty) } else { (ka, a.ty) };
                let f = if kind == TyK::Str { Builtin::StrRepeat } else { Builtin::ListRepeat };
                if swapped {
                    let n = self.coerce(a, INT, &Why::Value);
                    if n.is_literal() {
                        return builtin(f, vec![b, n], ty, span);
                    }
                    let (st, r) = self.temp("n", n);
                    return block(vec![st], builtin(f, vec![b, r], ty, span));
                }
                let n = self.coerce(b, INT, &Why::Value);
                return builtin(f, vec![a, n], ty, span);
            }
        }
        let is_tuple = |k: &TyK| matches!(k, TyK::Tuple(_));
        if let (BinOp::Add, TyK::Tuple(_), TyK::Tuple(_)) = (op, &ka, &kb) {
            let (mut setup, mut parts) = self.tuple_parts(a);
            let (more, rest) = self.tuple_parts(b);
            setup.extend(more);
            parts.extend(rest);
            let ty = self.t.tuple(parts.iter().map(|p| p.ty).collect());
            return block(setup, TExpr::new(TK::TupleLit(parts), ty, span));
        }
        if let (BinOp::Mul, TyK::Tuple(ts), TK::Int(n)) = (op, &ka, &b.kind) {
            if (1..=1000).contains(n) && ts.len() as i128 * *n <= 1000 {
                let n = *n as usize;
                let (setup, parts) = self.tuple_fields(a);
                let parts: Vec<TExpr> = std::iter::repeat_n(parts, n).flatten().collect();
                let ty = self.t.tuple(parts.iter().map(|p| p.ty).collect());
                return block(setup, TExpr::new(TK::TupleLit(parts), ty, span));
            }
        }
        if let (BinOp::Mul, TyK::Tuple(ts), TyK::Int(_)) = (op, &ka, &kb) {
            if ts.is_empty() {
                let (st, r) = self.temp("v", a);
                return block(vec![st, TStmt { span, kind: TS::Expr(b) }], r);
            }
            return match self.tuple_binary(op, a, b, span) {
                Ok(x) => x,
                Err((a, b)) => {
                    // `("a", 1) * n`
                    let all = self.prelude_call("list", vec![a], span);
                    let all = self.prelude_call("tuple", vec![all], span);
                    self.binary(op, all, b, span)
                }
            };
        }
        if let (BinOp::BitOr, TyK::Dict(k, x), TyK::Dict(l, y)) = (op, &ka, &kb) {
            // `{"a": 1} | {"b": "x"}`
            if self.t.zonk(*k) == self.t.zonk(*l) && self.join_types(*x, *y).is_none() {
                if let Some(t) = self.mixed(*x, *y, span) {
                    let ty = self.t.dict(*k, t);
                    let (a, b) = (self.wider_values(a, ty), self.wider_values(b, ty));
                    return self.binary(op, a, b, span);
                }
            }
        }
        // `(first,) + rest` where the length of `rest` is not known
        if op == BinOp::Add && is_tuple(&ka) && self.from_hook(b.ty).is_some() {
            let a = self.coerce(a, b.ty, &Why::Value);
            return self.binary(op, a, b, span);
        }
        if let (BinOp::Add, TyK::List(x), TyK::List(y)) = (op, &ka, &kb) {
            // `circles + squares`
            let all = if self.is_class(*x) && self.is_class(*y) { self.join_types(*x, *y) } else { None };
            let (a, b) = match all {
                Some(t) => {
                    let ty = self.t.list(t);
                    (self.collected(a, ty), self.collected(b, ty))
                }
                None => (a, b),
            };
            if self.t.unify(a.ty, b.ty) {
                let ty = a.ty;
                return builtin(Builtin::ListConcat, vec![a, b], ty, span);
            }
            if let Some(ty) = self.common_list(&a, *x, &b, *y) {
                let (a, b) = (self.items_as(a, ty), self.items_as(b, ty));
                return builtin(Builtin::ListConcat, vec![a, b], ty, span);
            }
            if let Some(t) = self.mixed(*x, *y, span) {
                let all = [a, b].into_iter().map(|x| Piece::All(Av::T(x))).collect();
                return self.pack(all, Some(t), span);
            }
            let (x, y) = (self.show(a.ty), self.show(b.ty));
            self.err(span, format!("cannot join `{x}` and `{y}`"), format!("tidak bisa menggabungkan `{x}` dan `{y}`"));
            return TExpr::error(span);
        }
        let (sign, method, reflected) = op_name(op);
        let sign = if op == BinOp::FloorDiv { "//" } else { sign };
        let text = |x: &str, y: &str| format!("unsupported operand type(s) for {sign}: '{x}' and '{y}'");
        let own = [(a.ty, method), (b.ty, reflected)].map(|(t, m)| self.find_method(t, m, Some(1)));
        // `today - due`: the operators of the library take no none.
        let of_std = own.iter().flatten().any(|(f, _)| self.d.func(*f).is_std);
        let (a, b) = if of_std && [&ka, &kb].iter().any(|k| matches!(k, TyK::Optional(_))) {
            match self.needed_pair(a, b, span, text) {
                Ok((ss, a, b)) => {
                    let x = self.binary(op, a, b, span);
                    return block(ss, x);
                }
                Err(ab) => ab,
            }
        } else {
            (a, b)
        };
        let own = own.iter().any(Option::is_some);
        let (a, b) = if own && !matches!(ka, TyK::Tuple(_)) {
            (a, b)
        } else {
            match self.tuple_binary(op, a, b, span) {
                Ok(x) => return x,
                Err(x) => x,
            }
        };
        let (a, b) = match self.object_operator(op, a, b, span) {
            Ok(x) => return x,
            Err(ab) => ab,
        };
        let (a, b) = match self.needed_pair(a, b, span, text) {
            Ok((ss, a, b)) => {
                let x = self.binary(op, a, b, span);
                return block(ss, x);
            }
            Err(ab) => ab,
        };
        let (x, y) = (self.show(a.ty), self.show(b.ty));
        let mut d = Diag::error(
            span,
            format!("`{sign}` does not work between `{x}` and `{y}`"),
            format!("`{sign}` tidak bisa dipakai antara `{x}` dan `{y}`"),
        );
        d = self.optional_help(d, if matches!(ka, TyK::Optional(_)) { &ka } else { &kb });
        d = self.convert_help(d, a.ty);
        d = self.convert_help(d, b.ty);
        if d.help.is_none() {
            if op == BinOp::Add && (ka == TyK::Str || kb == TyK::Str) {
                d = d.help("convert the other value with `str(...)`", "ubah nilai lainnya dengan `str(...)`");
            } else if (ka == TyK::Str && number(&kb)) || (kb == TyK::Str && number(&ka)) {
                d = d.help("convert the text with `int(...)` or `float(...)`", "ubah teksnya dengan `int(...)` atau `float(...)`");
            } else if (ka == TyK::Bool || kb == TyK::Bool) && matches!(op, BinOp::BitAnd | BinOp::BitOr) {
                d = d.help("use `and` / `or` for conditions", "gunakan `and` / `or` untuk syarat");
            } else if ka == TyK::Bool || kb == TyK::Bool {
                d = d.help("convert it with `int(...)`", "ubah dengan `int(...)`");
            } else if matches!(ka, TyK::Nom(n, _) if !self.is_std_mod(self.d.ty(n).module)) {
                d = d.help(format!("define `{method}(self, other)` in `{x}`"), format!("definisikan `{method}(self, other)` di `{x}`"));
            }
        }
        d = self.about_coroutine(d, a.ty);
        d = self.about_coroutine(d, b.ty);
        let text = self.operand_text(sign, a.ty, b.ty);
        self.mistake_with(vec![a, b], Raised::Type, text, d, span)
    }

    /// The operator method of `ty` can take `arg` without a type error.
    pub(super) fn accepts(&mut self, ty: Ty, method: &str, arg: &TExpr) -> bool {
        let Some((f, owner)) = self.find_method(ty, method, Some(1)) else { return false };
        let decl = self.d.func(f);
        let Some(te) = decl.params().first().and_then(|p| p.ty.clone()) else { return true };
        let module = decl.module;
        let env = self.owner_generics(f, owner);
        let want = self.lower_type_in(&te, module, &env);
        // `__from__` of the parameter may call functions that nobody has called before.
        if matches!(self.t.kind_ref(want), TyK::Dict(..) | TyK::List(_)) && self.container_in(arg.ty).is_some() {
            // `{} | OrderedDict()`: the class of the other side decides.
            return false;
        }
        let (start, n) = (self.snapshot(), self.cxr().diags.len());
        let ok = self.try_coerce(arg.clone(), want).is_ok();
        self.rollback(&start);
        self.cx().diags.truncate(n);
        ok
    }

    fn arithmetic(&mut self, op: BinOp, a: TExpr, b: TExpr, ka: &TyK, kb: &TyK, span: Span) -> TExpr {
        let floaty = matches!(ka, TyK::Float(_)) || matches!(kb, TyK::Float(_));
        if op == BinOp::Pow {
            return self.power(a, b, floaty, span);
        }
        if op == BinOp::Div {
            // Always a float; f32 only when nothing wider takes part.
            let narrow = |k: &TyK, x: &TExpr| matches!(k, TyK::Float(FloatKind::F32)) || x.is_literal_int();
            let f32s = [ka, kb].iter().any(|k| matches!(k, TyK::Float(FloatKind::F32)));
            let to = if f32s && narrow(ka, &a) && narrow(kb, &b) { F32 } else { FLOAT };
            // `10 / n` stays a division of whole numbers: the error for zero has another text than that of floats.
            let whole = !floaty && !matches!(b.kind, TK::Int(n) if n != 0);
            let rounded = |s: &mut Self, a: TExpr, b: TExpr| {
                let [a, b] = [a, b].map(|x| match x.kind {
                    TK::Int(_) if whole => {
                        let at = x.span;
                        TExpr::new(TK::Cast(x.boxed()), to, at)
                    },
                    _ => s.to_float(x, to),
                });
                TExpr { span, ..s.arith(Op2::Div, a, b) }
            };
            return self.exact_ratio(a, b, rounded, span);
        }
        let bits = matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr);
        if bits && floaty {
            let (sign, ..) = op_name(op);
            self.err(
                span,
                format!("`{sign}` works only on ints, not on floats"),
                format!("`{sign}` hanya untuk bilangan bulat, bukan float"),
            );
            return TExpr::error(span);
        }
        if let (TK::Int(x), TK::Int(y)) = (&a.kind, &b.kind) {
            if self.t.open_lit(a.ty) && self.t.open_lit(b.ty) {
                if let Some(v) = fold(op, *x, *y) {
                    self.t.unify(a.ty, b.ty);
                    return TExpr::new(TK::Int(v), a.ty, span);
                }
            }
        }
        let Some(machine) = machine_op(op) else { return TExpr::error(span) };
        if matches!(op, BinOp::Shl | BinOp::Shr) {
            return self.shift(machine, a, b, span);
        }
        match self.numeric_pair(a, b) {
            Ok((a, b)) => TExpr { span, ..self.arith(machine, a, b) },
            Err((a, b)) => {
                let (x, y) = (self.show(a.ty), self.show(b.ty));
                let (sign, ..) = op_name(op);
                self.diag(
                    Diag::error(
                        span,
                        format!("`{sign}` between `{x}` and `{y}`: neither type holds all values of the other"),
                        format!("`{sign}` antara `{x}` dan `{y}`: tidak ada tipe yang memuat semua nilai tipe lainnya"),
                    )
                    .help(format!("convert one side, for example `{x}(...)`"), format!("ubah salah satu sisi, misalnya `{x}(...)`")),
                );
                TExpr::error(span)
            }
        }
    }

    /// The type of `ages + [None]`, `[] + [None]`, `ints + [0.5]`; `x`, `y`: types of the elements.
    fn common_list(&mut self, a: &TExpr, x: Ty, b: &TExpr, y: Ty) -> Option<Ty> {
        let empty = |a: &TExpr| matches!(&a.kind, TK::ListLit(xs) if xs.is_empty());
        if empty(a) || empty(b) {
            return Some(if empty(a) { b.ty } else { a.ty });
        }
        let number = |s: &Self, t: Ty| matches!(s.t.kind_ref(t), TyK::Int(_) | TyK::Float(_)) || s.is_complex_type(t);
        let optional = [x, y].iter().any(|t| matches!(self.t.kind_ref(*t), TyK::Optional(_)));
        if !(optional || number(self, x) && number(self, y)) {
            return None;
        }
        let t = self.join_types(x, y)?;
        let t = self.settle(t);
        (!self.t.has_vars(t) && !self.t.has_error(t)).then(|| self.t.list(t))
    }

    /// A list with its elements in the type of `ty`.
    fn items_as(&mut self, x: TExpr, ty: Ty) -> TExpr {
        let &TyK::List(t) = self.t.kind_ref(ty) else { return x };
        if self.t.unify(x.ty, ty) {
            return x;
        }
        let span = x.span;
        if let TK::ListLit(xs) = x.kind {
            let xs = xs.into_iter().map(|x| self.coerce(x, t, &Why::Element)).collect();
            return TExpr::new(TK::ListLit(xs), ty, span);
        }
        let empty = TExpr::new(TK::ListLit(vec![]), ty, span);
        self.prelude_call("__as_items_of", vec![x, empty], span)
    }

    fn to_float(&mut self, x: TExpr, to: Ty) -> TExpr {
        if let TK::Int(v) = x.kind {
            return TExpr::new(TK::Float(v as f64), to, x.span);
        }
        let ty = self.concrete(x.ty);
        if ty == to { x } else { self.cast(TExpr { ty, ..x }, to) }
    }

    /// The result has the type of the left operand.
    fn shift(&mut self, op: Op2, a: TExpr, b: TExpr, span: Span) -> TExpr {
        if self.t.open_lit(b.ty) && b.is_literal_int() && !(self.t.open_lit(a.ty) && a.is_literal_int()) {
            if let TK::Int(v) = b.kind {
                if (0..=i8::MAX as i128).contains(&v) {
                    let to = self.concrete(a.ty);
                    let b = self.coerce(b, to, &Why::Value);
                    return TExpr { span, ..self.arith(op, a, b) };
                }
            }
        }
        let (ta, tb) = (self.concrete(a.ty), self.concrete(b.ty));
        let (a, b) = (TExpr { ty: ta, ..a }, TExpr { ty: tb, ..b });
        if ta == tb {
            return TExpr { span, ..self.arith(op, a, b) };
        }
        // Shift in 64 bits: every shift count is meaningful there.
        let wide = if ta == self.t.int(IntKind::U64) { ta } else { INT };
        let a = if ta == wide { a } else { self.cast(a, wide) };
        let b = if tb == wide { b } else { self.cast(b, wide) };
        let r = TExpr { span, ..self.arith(op, a, b) };
        if ta == wide { r } else { self.cast(r, ta) }
    }

    fn power(&mut self, a: TExpr, b: TExpr, floaty: bool, span: Span) -> TExpr {
        let negative = matches!(b.kind, TK::Int(v) if v < 0);
        if floaty || negative {
            let f32s = *self.t.kind_ref(a.ty) == TyK::Float(FloatKind::F32) && !matches!(self.t.kind_ref(b.ty), TyK::Float(FloatKind::F64));
            let (a, b) = (self.to_float(a, FLOAT), self.to_float(b, FLOAT));
            let small = match b.kind {
                TK::Float(2.0) => Some(2),
                TK::Float(3.0) => Some(3),
                _ => None,
            };
            let r = match small {
                Some(n) => self.repeat_mul(a, n, span),
                None => self.prelude_call("__power", vec![a, b], span),
            };
            return if f32s { self.cast(r, F32) } else { r };
        }
        if let (TK::Int(x), TK::Int(y)) = (&a.kind, &b.kind) {
            if self.t.open_lit(a.ty) && self.t.open_lit(b.ty) {
                if let Some(v) = fold(BinOp::Pow, *x, *y) {
                    return TExpr::new(TK::Int(v), a.ty, span);
                }
            }
        }
        let ty = self.concrete(a.ty);
        let a = TExpr { ty, ..a };
        if let TK::Int(n @ 1..=4) = b.kind {
            return self.repeat_mul(a, n, span);
        }
        let b = self.coerce(b, INT, &Why::Value);
        // Square and multiply. The base is not squared once more after the last step, so that only
        // results that are too large overflow.
        let one = TExpr::new(TK::Int(1), ty, span);
        let zero = int_lit(0, span);
        let (s1, base) = self.temp("base", a);
        let (s2, e) = self.temp("e", b);
        let (s3, r) = self.temp("pow", one);
        let st = |kind: TS| TStmt { kind, span };
        let msg = str_lit("negative exponent in an int power", span);
        let bad = st(TS::Expr(builtin(Builtin::Panic, vec![msg], NEVER, span)));
        let check = st(TS::If(binary(Op2::Lt, e.clone(), zero.clone()), vec![bad], vec![]));
        let odd = binary(Op2::Eq, binary(Op2::BitAnd, e.clone(), int_lit(1, span)), int_lit(1, span));
        let mul = st(TS::OpAssign(r.clone(), Op2::Mul, base.clone()));
        let half = st(TS::OpAssign(e.clone(), Op2::Shr, int_lit(1, span)));
        let square = st(TS::OpAssign(base.clone(), Op2::Mul, base));
        let more = binary(Op2::Gt, e.clone(), zero.clone());
        let body = vec![st(TS::If(odd, vec![mul], vec![])), half, st(TS::If(more, vec![square], vec![]))];
        let run = st(TS::Loop { cond: binary(Op2::Gt, e, zero), body, step: vec![] });
        block(vec![s1, s2, check, s3, run], r)
    }

    fn repeat_mul(&mut self, a: TExpr, n: i128, span: Span) -> TExpr {
        if n == 1 {
            return a;
        }
        let (st, x) = if a.is_simple() { (vec![], a) } else {
            let (st, x) = self.temp("x", a);
            (vec![st], x)
        };
        let sq = TExpr { span, ..binary(Op2::Mul, x.clone(), x.clone()) };
        let r = match n {
            2 => sq,
            3 => TExpr { span, ..binary(Op2::Mul, sq, x) },
            _ => {
                let (s2, q) = self.temp("q", sq);
                block(vec![s2], TExpr { span, ..binary(Op2::Mul, q.clone(), q) })
            }
        };
        block(st, r)
    }

    // --------------------------------------------------------- comparisons

    fn special(&self, a: &'a Expr, op: CmpOp, b: &'a Expr) -> bool {
        let none = |e: &Expr| matches!(e.kind, ExprKind::None);
        if self.asks_type(a, op, b) || self.asks_class_name(a, op, b) {
            return true;
        }
        match op {
            CmpOp::Eq | CmpOp::Ne => none(a) || none(b),
            CmpOp::Is | CmpOp::IsNot => none(a) || none(b) || self.names_type(b),
            _ => false,
        }
    }

    /// Any object may be compared with one of a class without type parameters: that says nothing
    /// about the type of `b` in `a is (b if c else d)`.
    fn is_plain_class(&self, t: Ty) -> bool {
        self.is_class(t) && matches!(self.t.kind_ref(t), TyK::Nom(_, ts) if ts.is_empty())
    }

    pub fn compare(&mut self, e: &'a Expr, a: &'a Expr, rest: &'a [(CmpOp, Expr)]) -> TExpr {
        let span = e.span;
        if let [(op, b)] = rest {
            if self.special(a, *op, b) {
                let c = self.cond(e);
                self.cx().flow = c.yes.join(c.no);
                return c.expr;
            }
            if matches!(op, CmpOp::In | CmpOp::NotIn) {
                let x = self.value(a, None);
                let x = self.seen(a, x);
                return self.membership(x, b, *op == CmpOp::NotIn, span);
            }
            let x = self.value(a, None);
            // `kind(x) == int` with `def kind(x): return type(x)`
            if matches!(op, CmpOp::Eq | CmpOp::Ne) && !self.strict && !self.cxr().env.is_std && self.names_type(b) && self.kind(x.ty) == TyK::Str {
                let same = self.is_named_type(x, b, span);
                return if *op == CmpOp::Ne { not(same) } else { same };
            }
            // `level == Level.Low` and `level == Low` alike.
            let hint = (!x.is_literal_int() && !self.is_plain_class(x.ty) && !has_float(b)).then_some(x.ty);
            let y = self.value(b, hint);
            let (x, y) = self.seen_both(*op, (a, x), (b, y));
            let (x, y) = if self.is_view(a) || self.is_view(b) { self.views(a, x, b, y, Some(*op)) } else { (x, y) };
            return self.cmp_typed(*op, x, y, span);
        }
        // `a < b < c`: every operand is evaluated once, and `c` only if `a < b`.
        let x = self.value(a, None);
        let x = if orders(rest[0].0) { self.hoped_value(x) } else { x };
        let x = self.seen(a, x);
        let (st, mut left) = self.temp("c", x);
        let mut tests: Vec<(TBlock, TExpr)> = vec![];
        for (i, (op, b)) in rest.iter().enumerate() {
            if matches!(op, CmpOp::In | CmpOp::NotIn) {
                let t = self.membership(left.clone(), b, *op == CmpOp::NotIn, span);
                tests.push((vec![], t));
                if i + 1 < rest.len() {
                    self.err(b.span, "`in` can only be the last comparison of a chain", "`in` hanya boleh menjadi perbandingan terakhir dalam rantai");
                }
                break;
            }
            let hint = Some(left.ty);
            let y = self.value(b, hint);
            let y = if orders(*op) { self.hoped_value(y) } else { y };
            let y = if i == 0 { self.seen(b, y) } else { y };
            if y.is_literal() {
                tests.push((vec![], self.cmp_typed(*op, left, y.clone(), span)));
                left = y;
                continue;
            }
            let (st, r) = self.temp("c", y);
            tests.push((vec![st], self.cmp_typed(*op, left, r.clone(), span)));
            left = r;
        }
        let mut out: Option<TExpr> = None;
        for (ss, t) in tests.into_iter().rev() {
            let t = match out {
                Some(o) => TExpr::new(TK::And(t.boxed(), o.boxed()), BOOL, span),
                None => t,
            };
            out = Some(block(ss, t));
        }
        block(vec![st], out.unwrap_or(TExpr::error(span)))
    }

    /// `x.__cmp__(y, equality)` gives a number below, equal to or above 0, or nan. Only in the library.
    fn compares(&mut self, t: Ty) -> bool {
        self.find_method(t, "__cmp__", Some(2)).is_some_and(|(f, _)| self.d.func(f).is_std)
    }

    /// `d.keys()` and `d.items()` are lists, but Python calculates with them and compares them as sets.
    pub fn views(&mut self, a: &Expr, x: TExpr, b: &Expr, y: TExpr, compare: Option<CmpOp>) -> (TExpr, TExpr) {
        // The library means the lists.
        if self.cxr().env.is_std {
            return (x, y);
        }
        let is = |s: &mut Self, e: &Expr, v: &TExpr| {
            let own = matches!(v.kind, TK::Call(i, _) | TK::CallMethod(i, _) if !s.is_std_inst(&s.insts[i.ix()]));
            s.is_view(e) && !own && matches!(s.kind(v.ty), TyK::List(_))
        };
        let (va, vb) = (is(self, a, &x), is(self, b, &y));
        if !va && !vb {
            return (x, y);
        }
        // Values that cannot stand in a set may be compared.
        let items = |s: &Self, e: &Expr| s.view_of(e) == Some("items");
        let f = if matches!(compare, Some(CmpOp::Eq | CmpOp::Ne)) && va && vb && items(self, a) && items(self, b) { "__item_dict" } else { "__key_set" };
        let mut turn = |v: TExpr, view: bool| {
            if !(view || compare.is_none() && matches!(self.kind(v.ty), TyK::List(_) | TyK::Dict(..))) {
                return v;
            }
            let Some(f) = self.prelude_fn(f) else { return v };
            let span = v.span;
            self.call_fn(f, None, None, &[], vec![CallArg { name: None, value: Av::T(v) }], None, span)
        };
        (turn(x, va), turn(y, vb))
    }

    /// The method, for `d.keys()` or a variable with it.
    fn view_of(&self, e: &Expr) -> Option<&'static str> {
        view_name(e).or_else(|| match &e.kind {
            ExprKind::Name(_) if !self.view_vars.is_empty() => self.view_vars.get(&self.view_place(e)?).copied(),
            _ => None,
        })
    }

    /// It can stand where Python expects a set.
    pub(super) fn is_view(&self, e: &Expr) -> bool {
        self.view_of(e).is_some_and(|n| n != "values")
    }

    pub(super) fn view_place(&self, e: &Expr) -> Option<Span> {
        let ExprKind::Name(n) = &e.kind else { return None };
        match self.resolve(n) {
            Res::Var(v) => Some(self.cxr().vars[v.ix()].span),
            Res::Entry(en) => en.var.map(|g| self.d.globals[g.ix()].span),
            _ => None,
        }
    }

    /// `names = d.keys()`
    pub(super) fn note_view(&mut self, target: &'a Expr, value: &'a Expr, x: &TExpr) {
        if matches!(target.kind, ExprKind::Name(_)) && !self.cxr().env.is_std && self.type_of(value).is_some() {
            self.class_names.insert(target.span);
        }
        if let (ExprKind::Name(_), Some(n)) = (&target.kind, view_name(value)) {
            if self.is_dict_part(x) {
                self.view_vars.insert(target.span, n);
            }
        }
    }

    /// The result of a method of a dict.
    fn is_dict_part(&mut self, x: &TExpr) -> bool {
        let (TK::Call(_, args) | TK::CallMethod(_, args) | TK::Builtin(_, args)) = &x.kind else { return false };
        let of = args.first().map(|o| o.ty);
        // Python writes `odict_keys(` for an `OrderedDict`.
        let is_dict = of.is_some_and(|t| match self.kind(t) {
            TyK::Dict(..) => true,
            TyK::Nom(d, _) => &*self.d.ty(d).name != "OrderedDict" && self.container_in(t).is_some_and(|t| matches!(self.t.kind_ref(t), TyK::Dict(..))),
            _ => false,
        });
        is_dict && matches!(self.kind(x.ty), TyK::List(_))
    }

    /// The text of `d.keys()` begins with `dict_keys(`.
    pub(super) fn view_text(&mut self, e: &Expr, x: TExpr) -> TExpr {
        let Some(n) = self.view_of(e).filter(|_| !self.cxr().env.is_std) else { return x };
        if !(self.is_dict_part(&x) || matches!(e.kind, ExprKind::Name(_)) && matches!(self.kind(x.ty), TyK::List(_))) {
            return x;
        }
        let span = x.span;
        let text = self.to_str(x);
        TExpr::new(TK::Concat(vec![str_lit(&format!("dict_{n}("), span), text, str_lit(")", span)]), STR, span)
    }

    /// Compares two values.
    pub fn cmp_typed(&mut self, op: CmpOp, a: TExpr, b: TExpr, span: Span) -> TExpr {
        if self.is_mistake(&a) || self.is_mistake(&b) {
            let x = if self.is_mistake(&a) { a } else { block(vec![TStmt { span: a.span, kind: TS::Expr(a) }], b) };
            return self.mistake_as(x, BOOL);
        }
        let (la, lb) = (a.is_literal_int() && self.t.open_lit(a.ty), b.is_literal_int() && self.t.open_lit(b.ty));
        let ka = if la { TyK::Int(IntKind::I64) } else { self.kind(a.ty) };
        let kb = if lb { TyK::Int(IntKind::I64) } else { self.kind(b.ty) };
        if ka == TyK::Error || kb == TyK::Error {
            return TExpr { ty: BOOL, ..TExpr::error(span) };
        }
        if matches!(op, CmpOp::Is | CmpOp::IsNot) {
            return self.identity(a, b, op == CmpOp::IsNot, span);
        }
        if !self.cxr().env.is_std && (self.outcome(a.ty).is_some() || self.outcome(b.ty).is_some()) {
            return self.outcome_cmp(op, a, b, span);
        }
        // `kind == Dog` after `kind = type(pet)`
        if matches!(op, CmpOp::Eq | CmpOp::Ne) && !self.cxr().env.is_std && !self.strict {
            let class = |s: &Self, k: &TyK| matches!(k, TyK::Func(_, made) if s.is_class(*made));
            let (name, kind) = (TyK::Str, |x: &TExpr, f: &TExpr| vec![f.clone(), x.clone()]);
            let args = match (ka == name && class(self, &kb), kb == name && class(self, &ka)) {
                (true, _) => Some(kind(&a, &b)),
                (_, true) => Some(kind(&b, &a)),
                _ => None,
            };
            if let Some(args) = args {
                let same = self.prelude_call("__is_kind", args, span);
                return if op == CmpOp::Ne { not(same) } else { same };
            }
        }
        let hopeful = orders(op) && [&ka, &kb].iter().any(|k| matches!(k, TyK::Optional(_)));
        if hopeful && [&a, &b].iter().any(|x| self.hope(x).is_some()) {
            let (a, b) = (self.hoped_value(a), self.hoped_value(b));
            return self.cmp_typed(op, a, b, span);
        }
        let machine = match op {
            CmpOp::Eq => Op2::Eq,
            CmpOp::Ne => Op2::Ne,
            CmpOp::Lt => Op2::Lt,
            CmpOp::Le => Op2::Le,
            CmpOp::Gt => Op2::Gt,
            _ => Op2::Ge,
        };
        let number = |k: &TyK| matches!(k, TyK::Int(_) | TyK::Float(_));
        // `flag == 1`: true is 1.
        if ka == TyK::Bool && number(&kb) || number(&ka) && kb == TyK::Bool {
            let (a, b) = if ka == TyK::Bool { (self.cast(a, INT), b) } else { (a, self.cast(b, INT)) };
            return self.cmp_typed(op, a, b, span);
        }
        if number(&ka) && number(&kb) {
            // Comparing with a literal outside the range of a small type is still well defined.
            let (a, b) = self.widen_for_literal(a, b);
            if let Some(exact) = self.exact_compare(machine, &a, &b, &ka, &kb, span) {
                return exact;
            }
            return match self.numeric_pair(a, b) {
                Ok((a, b)) => TExpr::new(TK::Binary(machine, a.boxed(), b.boxed()), BOOL, span),
                Err((a, b)) => {
                    let (x, y) = (self.show(a.ty), self.show(b.ty));
                    self.diag(
                        Diag::error(
                            span,
                            format!("cannot compare `{x}` with `{y}`: neither type holds all values of the other"),
                            format!("tidak bisa membandingkan `{x}` dengan `{y}`: tidak ada tipe yang memuat semua nilai tipe lainnya"),
                        )
                        .help(format!("convert one side, for example `{x}(...)`"), format!("ubah salah satu sisi, misalnya `{x}(...)`")),
                    );
                    TExpr { ty: BOOL, ..TExpr::error(span) }
                }
            };
        }
        if ka == TyK::Bool && kb == TyK::Bool {
            return TExpr::new(TK::Binary(machine, a.boxed(), b.boxed()), BOOL, span);
        }
        if let (TyK::Set(_), TyK::Set(_), CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge) = (&ka, &kb, op) {
            let method = match op {
                CmpOp::Le => "issubset",
                CmpOp::Ge => "issuperset",
                _ => "__part_of",
            };
            if op != CmpOp::Gt {
                return self.method_call_typed(a, method, vec![b], span);
            }
            let mut out = vec![];
            let a = self.hold(a, &mut out);
            let r = self.method_call_typed(b, method, vec![a], span);
            return block(out, r);
        }
        // `level == 3` where `class Level(IntEnum)`
        let value = |k: &TyK| number(k) || *k == TyK::Str;
        if (value(&kb) && self.is_plain_enum(a.ty)) || (value(&ka) && self.is_plain_enum(b.ty)) {
            let (a, b) = (self.plain_value(a), self.plain_value(b));
            return self.cmp_typed(op, a, b, span);
        }
        // `edge == (1, "a")` where `class Edge(NamedTuple)`
        if self.is_named_tuple(a.ty) != self.is_named_tuple(b.ty) && (matches!(ka, TyK::Tuple(_)) || matches!(kb, TyK::Tuple(_))) {
            let (a, b) = (self.plain_tuple(a), self.plain_tuple(b));
            return self.cmp_typed(op, a, b, span);
        }
        if let (TyK::Tuple(x), TyK::Tuple(y)) = (&ka, &kb) {
            if x.len() != y.len() {
                return self.cmp_lengths(op, a, x, b, y, span);
            }
        }
        // An operator method that takes another type than its own.
        let equality = matches!(op, CmpOp::Eq | CmpOp::Ne);
        let test = boolean(equality, span);
        let differs = self.t.zonk(a.ty) != self.t.zonk(b.ty);
        // `price > 5` for a number type of the library, or an order in which not everything has a place.
        let mixed = self.is_json(a.ty) || self.is_json(b.ty);
        if !mixed && self.compares(a.ty) && (differs || self.find_method(a.ty, "__lt__", Some(1)).is_none()) {
            let r = self.method_call_typed(a, "__cmp__", vec![b, test], span);
            return TExpr::new(TK::Binary(machine, r.boxed(), TExpr::new(TK::Float(0.0), FLOAT, span).boxed()), BOOL, span);
        }
        if !mixed && differs && self.compares(b.ty) {
            let mut out = vec![];
            let a = self.hold(a, &mut out);
            let r = self.method_call_typed(b, "__cmp__", vec![a, test], span);
            let r = TExpr::new(TK::Binary(machine, TExpr::new(TK::Float(0.0), FLOAT, span).boxed(), r.boxed()), BOOL, span);
            return block(out, r);
        }
        // `a > b` is `b < a` and `a != b` is `not a == b`, unless the class says it itself.
        let own = match op {
            CmpOp::Gt => "__gt__",
            CmpOp::Ge => "__ge__",
            CmpOp::Le => "__le__",
            CmpOp::Ne => "__ne__",
            _ => "",
        };
        if matches!(ka, TyK::Nom(..)) && !own.is_empty() && self.find_method(a.ty, own, Some(1)).is_some() {
            let r = self.method_call_typed(a, own, vec![b], span);
            return self.coerce(r, BOOL, &Why::Value);
        }
        if let TyK::Nom(..) = ka {
            let method = match op {
                _ if equality => "__eq__",
                CmpOp::Lt => "__lt__",
                CmpOp::Le => "__le__",
                CmpOp::Gt => "__gt__",
                _ => "__ge__",
            };
            if self.t.zonk(a.ty) != self.t.zonk(b.ty) {
                if let Some((f, owner)) = self.find_method(a.ty, method, Some(1)) {
                    let same = match &self.d.func(f).params()[0].ty {
                        Some(te) => {
                            let (te, module) = (te.clone(), self.d.func(f).module);
                            let env = self.owner_generics(f, owner);
                            let t = self.lower_type_in(&te, module, &env);
                            self.is_class(t) || self.t.get(t) == self.t.get(a.ty)
                        }
                        None => false,
                    };
                    if !same {
                        let r = self.method_call_typed(a, method, vec![b], span);
                        let r = self.coerce(r, BOOL, &Why::Value);
                        return if op == CmpOp::Ne { TExpr { span, ..not(r) } } else { r };
                    }
                }
            }
        }
        // `{"x": 1} == OrderedDict(x=1)`, `"if" == symbol`: the object on the right side knows how.
        let other = matches!(ka, TyK::NoneT) || differs && matches!(ka, TyK::Nom(..)) && !mixed && self.is_class(a.ty) && self.find_method(a.ty, "__eq__", Some(1)).is_none();
        let plain = equality && other || matches!(ka, TyK::Dict(..) | TyK::List(_) | TyK::Str | TyK::Int(_) | TyK::Float(_) | TyK::Bool | TyK::Tuple(_));
        if let (true, TyK::Nom(..)) = (equality && plain, &kb) {
            let any = |c: &Self, f| c.d.func(f).params()[0].ty.is_none();
            if self.find_method(b.ty, "__eq__", Some(1)).is_some_and(|(f, _)| any(self, f)) {
                let mut out = vec![];
                let a = self.hold(a, &mut out);
                let r = self.method_call_typed(b, "__eq__", vec![a], span);
                let r = self.coerce(r, BOOL, &Why::Value);
                return block(out, if op == CmpOp::Ne { TExpr { span, ..not(r) } } else { r });
            }
        }
        // `2 < version`
        if let (false, true, TyK::Nom(..)) = (equality, plain, &kb) {
            let (turned, method) = match op {
                CmpOp::Lt => (CmpOp::Gt, "__gt__"),
                CmpOp::Le => (CmpOp::Ge, "__ge__"),
                CmpOp::Gt => (CmpOp::Lt, "__lt__"),
                _ => (CmpOp::Le, "__le__"),
            };
            let any = |c: &Self, f| c.d.func(f).params()[0].ty.is_none() && !c.d.func(f).is_std;
            if self.find_method(b.ty, method, Some(1)).is_some_and(|(f, _)| any(self, f)) {
                let mut out = vec![];
                let a = self.hold(a, &mut out);
                let r = self.cmp_typed(turned, b, a, span);
                return block(out, r);
            }
        }
        let (a, b) = if equality {
            (a, b)
        } else {
            let sign = match op {
                CmpOp::Lt => "<",
                CmpOp::Le => "<=",
                CmpOp::Gt => ">",
                _ => ">=",
            };
            match self.needed_pair(a, b, span, |x, y| format!("'{sign}' not supported between instances of '{x}' and '{y}'")) {
                Ok((ss, a, b)) => {
                    let x = self.cmp_typed(op, a, b, span);
                    return block(ss, x);
                }
                Err(ab) => ab,
            }
        };
        let (a, b) = self.both_frozen(a, b);
        let (a, b) = self.ints_and_floats(a, b);
        let (a, b) = if equality { self.with_none(a, b) } else { (a, b) };
        let mark = self.t.mark();
        let mut common = self.join_types(a.ty, b.ty);
        if common.is_none() && equality && !self.strict && self.mentions_json(a.ty) != self.mentions_json(b.ty) {
            // `users == rows` with a `list[User]` and a `list[Json]`
            self.t.rollback(mark);
            let holds = |s: &Self, t: Ty| matches!(s.t.kind_ref(t), TyK::List(_) | TyK::Dict(..) | TyK::Set(_) | TyK::Tuple(_));
            common = self.mixed_type().filter(|_| holds(self, a.ty) && holds(self, b.ty));
        }
        let Some(common) = common else {
            self.t.rollback(mark);
            let (x, y) = (self.show(a.ty), self.show(b.ty));
            let mut d = Diag::error(
                span,
                format!("cannot compare `{x}` with `{y}`"),
                format!("tidak bisa membandingkan `{x}` dengan `{y}`"),
            );
            if (ka == TyK::Str && number(&kb)) || (kb == TyK::Str && number(&ka)) {
                d = d.help("convert one side with `str(...)` or `int(...)`", "ubah salah satu sisi dengan `str(...)` atau `int(...)`");
            }
            let d = self.about_coroutine(d, a.ty);
            let d = self.about_coroutine(d, b.ty);
            let sign = match op {
                CmpOp::Lt => "<",
                CmpOp::Le => "<=",
                CmpOp::Gt => ">",
                CmpOp::Ge => ">=",
                _ if self.of_free_param(&a) || self.of_free_param(&b) => {
                    // `def show(self, node="root")`, `if node == "root"`: false where a call gives an object.
                    let out = [a, b].into_iter().map(|x| TStmt { span, kind: TS::Expr(x) }).collect();
                    return block(out, boolean(op == CmpOp::Ne, span));
                }
                _ => {
                    self.diag(d);
                    return TExpr { ty: BOOL, ..TExpr::error(span) };
                }
            };
            let text = self.operand_text(sign, a.ty, b.ty);
            let x = self.mistake_with(vec![a, b], Raised::Type, text, d, span);
            return self.mistake_as(x, BOOL);
        };
        let a = self.coerce(a, common, &Why::Value);
        let b = self.coerce(b, common, &Why::Value);
        if matches!(a.kind, TK::Error) || matches!(b.kind, TK::Error) {
            return TExpr { ty: BOOL, ..TExpr::error(span) };
        }
        if !equality && self.partly_ordered(common) && !self.ordered(common) {
            return self.cmp_parts(machine, a, b, common, span);
        }
        if equality {
            self.need(Op::Eq, common, span);
        } else {
            self.need(Op::Lt, common, span);
            if matches!(op, CmpOp::Le | CmpOp::Ge) {
                self.need(Op::Eq, common, span);
            }
        }
        if self.may_run_code(common, 0) {
            self.after_call();
        }
        let c = match op {
            CmpOp::Eq => Cmp::Eq,
            CmpOp::Ne => Cmp::Ne,
            CmpOp::Lt => Cmp::Lt,
            CmpOp::Le => Cmp::Le,
            CmpOp::Gt => Cmp::Gt,
            _ => Cmp::Ge,
        };
        TExpr::new(TK::Cmp(c, a.boxed(), b.boxed()), BOOL, span)
    }

    /// A parameter without a type: every call decides which one it has.
    fn of_free_param(&self, x: &TExpr) -> bool {
        match &x.kind {
            TK::Var(v) if !self.strict => {
                // Also where the parameter gets another value and so has become a variable of its own.
                let name = &self.cxr().vars[v.ix()].name;
                let name = name.split(crate::rebind::MARK).next().unwrap_or(name);
                let InstKind::Fn(f) = self.insts[self.cxr().inst.ix()].kind else { return false };
                let d = self.d.func(f);
                !d.is_std && d.def.params.iter().any(|p| *p.name.name == *name && p.ty.is_none())
            }
            TK::Unwrap(x, _) => self.of_free_param(x),
            _ => false,
        }
    }

    /// `m == None`, `m in ("+", 3, None)` with a `Json`: its none is equal to every other one.
    fn with_none(&mut self, a: TExpr, b: TExpr) -> (TExpr, TExpr) {
        let none = |s: &Self, t: Ty| matches!(s.t.kind_ref(t), TyK::NoneT | TyK::Optional(_));
        let (to_a, to_b) = (self.is_json(a.ty) && none(self, b.ty), self.is_json(b.ty) && none(self, a.ty));
        if to_a {
            let b = self.coerce(b, a.ty, &Why::Value);
            return (a, b);
        }
        if to_b {
            let a = self.coerce(a, b.ty, &Why::Value);
            return (a, b);
        }
        (a, b)
    }

    /// `sys.version_info >= (3, 8)`: when the shorter tuple is the beginning of the other one, it is the smaller one.
    fn cmp_lengths(&mut self, op: CmpOp, a: TExpr, x: &[Ty], b: TExpr, y: &[Ty], span: Span) -> TExpr {
        let (mut setup, first) = self.tuple_fields(a);
        let (more, second) = self.tuple_fields(b);
        setup.extend(more);
        if let CmpOp::Eq | CmpOp::Ne = op {
            return block(setup, boolean(op == CmpOp::Ne, span));
        }
        let n = x.len().min(y.len());
        let mut part = |parts: Vec<TExpr>, ts: &[Ty]| {
            let ty = self.t.tuple(ts[..n].to_vec());
            TExpr::new(TK::TupleLit(parts.into_iter().take(n).collect()), ty, span)
        };
        let (a, b) = (part(first, x), part(second, y));
        let op = match (op, x.len() < y.len()) {
            (CmpOp::Lt | CmpOp::Le, true) => CmpOp::Le,
            (CmpOp::Lt | CmpOp::Le, false) => CmpOp::Lt,
            (_, true) => CmpOp::Gt,
            (_, false) => CmpOp::Ge,
        };
        let r = self.cmp_typed(op, a, b, span);
        block(setup, r)
    }

    /// Values of the type can be sorted.
    fn ordered(&mut self, ty: Ty) -> bool {
        match self.t.get(ty) {
            TyK::Tuple(ts) => ts.iter().all(|t| self.ordered(*t)),
            TyK::List(t) => self.ordered(t),
            TyK::Dict(..) | TyK::Set(_) | TyK::Optional(_) | TyK::Func(..) | TyK::NoneT => false,
            TyK::Nom(..) => self.find_method(ty, "__lt__", Some(1)).is_some(),
            _ => true,
        }
    }

    /// Tuples can be sorted as long as the parts that have an order differ.
    fn partly_ordered(&mut self, ty: Ty) -> bool {
        match self.t.get(ty) {
            TyK::Tuple(ts) => ts.first().is_some_and(|t| self.partly_ordered(*t)),
            TyK::Optional(t) => !self.strict && self.partly_ordered(t),
            _ => self.ordered(ty),
        }
    }

    /// `(name, info) < (name, info)` where `info` has no order, as in `sorted(d.items())`: the names decide.
    fn cmp_parts(&mut self, op: Op2, a: TExpr, b: TExpr, ty: Ty, span: Span) -> TExpr {
        let TyK::Tuple(ts) = self.t.get(ty) else { return TExpr::error(span) };
        let (s1, a) = self.temp("a", a);
        let (s2, b) = self.temp("b", b);
        let mut tests = vec![];
        let mut last = boolean(matches!(op, Op2::Le | Op2::Ge), span);
        for (i, t) in ts.iter().enumerate() {
            if !self.partly_ordered(*t) {
                let shown = self.show(*t);
                let msg = str_lit(&format!("values of type `{shown}` have no order, and the parts before them are equal"), span);
                let bad = TStmt { kind: TS::Expr(builtin(Builtin::Panic, vec![msg], NEVER, span)), span };
                last = block(vec![bad], last);
                break;
            }
            let part = |x: &TExpr| TExpr::new(TK::TupleField(x.clone().boxed(), i as u32), *t, span);
            let less = if matches!(op, Op2::Lt | Op2::Le) { CmpOp::Lt } else { CmpOp::Gt };
            let differ = self.cmp_typed(CmpOp::Ne, part(&a), part(&b), span);
            let (mut x, mut y) = (part(&a), part(&b));
            if let &TyK::Optional(t) = self.t.kind_ref(*t) {
                // Only one of them can be none, they are not equal.
                let (sign, name) = (if less == CmpOp::Lt { "<" } else { ">" }, self.python_name(t));
                let text = |a: &str, b: &str| Use::Other(format!("'{sign}' not supported between instances of '{a}' and '{b}'"));
                x = self.or_raise(x, t, &text("NoneType", &name));
                y = self.or_raise(y, t, &text(&name, "NoneType"));
            }
            tests.push((differ, self.cmp_typed(less, x, y, span)));
        }
        let r = tests.into_iter().rev().fold(last, |rest, (differ, less)| {
            TExpr::new(TK::Cond(differ.boxed(), less.boxed(), rest.boxed()), BOOL, span)
        });
        block(vec![s1, s2], r)
    }

    /// `x: u8; x < 1000` compares as int.
    fn widen_for_literal(&mut self, mut a: TExpr, mut b: TExpr) -> (TExpr, TExpr) {
        for swap in [false, true] {
            let (x, y) = if swap { (&mut b, &mut a) } else { (&mut a, &mut b) };
            if let (TK::Int(v), true, TyK::Int(k)) = (&y.kind, self.t.open_lit(y.ty), self.t.get(x.ty)) {
                if (*v < k.min() || *v > k.max()) && Self::int_fits(k, IntKind::I64) && k != IntKind::I64 {
                    let old = std::mem::replace(x, TExpr::error(x.span));
                    *x = self.cast(old, INT);
                }
            }
        }
        (a, b)
    }

    fn identity(&mut self, a: TExpr, b: TExpr, negated: bool, span: Span) -> TExpr {
        let answer = |e: TExpr| if negated { not(e) } else { e };
        let [a, b] = [a, b].map(|x| match self.t.get(x.ty) {
            TyK::Optional(t) if self.is_json(t) => self.coerce(x, t, &Why::Value),
            _ => x,
        });
        // `j["on"] is True`
        let value = |c: &Self, t: Ty| c.is_json(t) || matches!(c.t.kind_ref(t), TyK::Bool | TyK::Int(_) | TyK::Str);
        if (self.is_json(a.ty) || self.is_json(b.ty)) && value(self, a.ty) && value(self, b.ty) {
            let json = if self.is_json(a.ty) { a.ty } else { b.ty };
            let (a, b) = (self.coerce(a, json, &Why::Value), self.coerce(b, json, &Why::Value));
            return answer(self.method_call_typed(a, "__is__", vec![b], span));
        }
        // `done is True`: there is only one of each bool, and nothing else is one.
        let inner = |c: &Self, t: Ty| if let &TyK::Optional(t) = c.t.kind_ref(t) { c.t.get(t) } else { c.t.get(t) };
        let (ka, kb) = (inner(self, a.ty), inner(self, b.ty));
        if ka == TyK::Bool || kb == TyK::Bool {
            if ka == kb {
                return self.cmp_typed(if negated { CmpOp::Ne } else { CmpOp::Eq }, a, b, span);
            }
            if !matches!((&ka, &kb), (TyK::Var(_) | TyK::Error, _) | (_, TyK::Var(_) | TyK::Error)) && !self.is_json(a.ty) && !self.is_json(b.ty) {
                let steps = [a, b].map(|x| TStmt { span, kind: TS::Expr(x) }).into();
                return block(steps, boolean(negated, span));
            }
        }
        let (x, y) = (self.show(a.ty), self.show(b.ty));
        let common = self.join_types(a.ty, b.ty);
        let object = |c: &Self, t: Ty| c.is_class(t) || matches!(c.t.kind_ref(t), TyK::List(_) | TyK::Dict(..) | TyK::Set(_));
        if common.is_none() && (object(self, a.ty) || object(self, b.ty)) {
            let steps = [a, b].map(|x| TStmt { span, kind: TS::Expr(x) }).into();
            return block(steps, boolean(negated, span));
        }
        let inner = common.map(|c| if let TyK::Optional(t) = self.kind(c) { t } else { c });
        if let Some(TyK::Nom(d, _)) = inner.map(|t| self.kind(t)) {
            // There is only one of each member of an enum.
            let t = self.d.ty(d);
            if t.kind == TypeKind::Enum && t.variants.iter().all(|v| v.fields.is_empty()) {
                return self.cmp_typed(if negated { CmpOp::Ne } else { CmpOp::Eq }, a, b, span);
            }
        }
        if inner.is_some_and(|t| self.is_json(t)) && !self.strict {
            let json = inner.unwrap_or(ERROR);
            for x in [&a, &b] {
                self.changes_inside(x);
            }
            let [a, b] = [a, b].map(|x| self.coerce(x, json, &Why::Value));
            let e = self.method_call_typed(a, "__is", vec![b], span);
            return if negated { not(e) } else { e };
        }
        if matches!(inner.map(|t| self.kind(t)), Some(TyK::Func(..))) {
            return self.cmp_typed(if negated { CmpOp::Ne } else { CmpOp::Eq }, a, b, span);
        }
        let container = |s: &Self, t: Ty| matches!(s.t.kind_ref(t), TyK::List(_) | TyK::Dict(..) | TyK::Set(_));
        if let (Some(c), Some(t)) = (common.filter(|c| matches!(self.t.kind_ref(*c), TyK::Optional(_))), inner.filter(|t| container(self, *t))) {
            // `cache.get(key) is rows`
            let [a, b] = [a, b].map(|x| self.coerce(x, c, &Why::Value));
            let (s1, a) = self.temp("a", a);
            let (s2, b) = self.temp("b", b);
            let parts = [&a, &b].map(|x| unwrap(x.clone(), t, false)).into();
            let same = and(not(is_none(b.clone())), builtin(Builtin::RefEq, parts, BOOL, span));
            let both = TExpr::new(TK::Cond(is_none(a).boxed(), is_none(b).boxed(), same.boxed()), BOOL, span);
            return block(vec![s1, s2], answer(both));
        }
        let reference = common.is_some_and(|c| matches!(self.t.kind_ref(c), TyK::List(_) | TyK::Dict(..) | TyK::Set(_)) || inner.is_some_and(|t| self.is_class(t)));
        let (Some(c), true) = (common, reference) else {
            self.diag(
                Diag::error(
                    span,
                    format!("`is` compares the identity of two objects; it does not work between `{x}` and `{y}`"),
                    format!("`is` membandingkan identitas dua objek; tidak bisa dipakai antara `{x}` dan `{y}`"),
                )
                .help("use `==` to compare values", "gunakan `==` untuk membandingkan nilai"),
            );
            return TExpr { ty: BOOL, ..TExpr::error(span) };
        };
        let a = self.coerce(a, c, &Why::Value);
        let b = self.coerce(b, c, &Why::Value);
        answer(builtin(Builtin::RefEq, vec![a, b], BOOL, span))
    }

    // ----------------------------------------------------------------- in

    fn membership(&mut self, x: TExpr, b: &'a Expr, negated: bool, span: Span) -> TExpr {
        let e = self.contains(x, b, span);
        TExpr { span, ty: BOOL, ..if negated && !matches!(e.kind, TK::Error) { not(e) } else { e } }
    }

    fn contains(&mut self, x: TExpr, b: &'a Expr, span: Span) -> TExpr {
        // `x in range(a, b)`
        if let ExprKind::Call { callee, args } = &b.kind {
            let is_range = matches!(&callee.kind, ExprKind::Name(n)
                if matches!(self.resolve(n), Res::Entry(en) if en.builtin == Some(Bi::Range) && en.var.is_none()));
            if is_range && matches!(self.t.kind_ref(x.ty), TyK::Float(_)) && !self.cxr().env.is_std {
                let (mut st, whole, x) = self.whole_part(x, span);
                let found = self.contains(x, b, span);
                let (more, found) = self.temp("found", found);
                st.push(more);
                return block(st, and(found, whole));
            }
            if is_range && (1..=3).contains(&args.len()) && args.iter().all(|a| a.name.is_none()) {
                let x = self.coerce(x, INT, &Why::Value);
                let (s0, x) = self.temp("x", x);
                let mut ss = vec![s0];
                let mut bounds = vec![];
                for a in args {
                    let v = self.expr_to(&a.value, INT, &Why::Value);
                    let v = if v.is_literal() { v } else {
                        let (st, r) = self.temp("b", v);
                        ss.push(st);
                        r
                    };
                    bounds.push(v);
                }
                let (lo, hi) = if bounds.len() == 1 { (int_lit(0, span), bounds[0].clone()) } else { (bounds[0].clone(), bounds[1].clone()) };
                let Some(step) = bounds.get(2).cloned() else {
                    return block(ss, and(binary(Op2::Le, lo, x.clone()), binary(Op2::Lt, x, hi)));
                };
                let up = and(binary(Op2::Le, lo.clone(), x.clone()), binary(Op2::Lt, x.clone(), hi.clone()));
                let down = and(binary(Op2::Ge, lo.clone(), x.clone()), binary(Op2::Gt, x.clone(), hi));
                let positive = binary(Op2::Gt, step.clone(), int_lit(0, span));
                let within = TExpr::new(TK::Cond(positive.boxed(), up.boxed(), down.boxed()), BOOL, span);
                let hits = binary(Op2::Eq, binary(Op2::Mod, binary(Op2::Sub, x, lo), step), int_lit(0, span));
                return block(ss, and(within, hits));
            }
        }
        // `x in ["a", "b"]`: no list is built.
        if let ExprKind::List(items) | ExprKind::Tuple(items) | ExprKind::Set(items) = &b.kind {
            let literal = |e: &Expr| matches!(e.kind, ExprKind::Int(_) | ExprKind::Str(_) | ExprKind::Bool(_));
            if (1..=8).contains(&items.len()) && (matches!(b.kind, ExprKind::Tuple(_)) || items.iter().all(literal)) {
                let (st, x) = if x.is_literal() { (vec![], x) } else {
                    let (st, r) = self.temp("x", x);
                    (vec![st], r)
                };
                let mut out: Option<TExpr> = None;
                for i in items {
                    let y = self.value(i, Some(x.ty));
                    let t = self.equal_element(x.clone(), y, span);
                    out = Some(match out {
                        Some(o) => or(o, t),
                        None => t,
                    });
                }
                return block(st, out.unwrap_or(boolean(false, span)));
            }
        }
        let c = self.looked_through(b);
        let c = self.needed(c, Use::Other("argument of type 'NoneType' is not iterable".into()));
        let c = if self.find_method(c.ty, "__contains__", Some(1)).is_some() { c } else { self.plain_tuple(c) };
        let c = self.seen(b, c);
        if let (TyK::Optional(t), TyK::Dict(k, _) | TyK::Set(k) | TyK::List(k)) = (self.t.get(x.ty), self.kind(c.ty)) {
            if !matches!(self.kind(k), TyK::Optional(_) | TyK::Var(_) | TyK::NoneT) && !self.is_json(k) && !self.cxr().env.is_std {
                // None is not among the values of such a container.
                let (mut st, x) = self.hoist(x, "x");
                let (more, c) = if c.is_simple() { (vec![], c) } else { self.hoist(c, "c") };
                st.extend(more);
                let found = self.contained(unwrap(x.clone(), t, false), c, span);
                return block(st, and(not(is_none(x)), found));
            }
        }
        self.contained(x, c, span)
    }

    /// `2.5 in counts`: the ints there stay ints.
    fn float_among_ints(&mut self, x: TExpr, c: TExpr, span: Span) -> TExpr {
        let (mut st, whole, x) = self.whole_part(x, span);
        let (more, c) = if c.is_simple() { (vec![], c) } else { self.hoist(c, "c") };
        st.extend(more);
        let found = self.contained(x, c, span);
        block(st, and(whole, found))
    }

    /// Whether a float is a whole number, and this number.
    fn whole_part(&mut self, x: TExpr, span: Span) -> (TBlock, TExpr, TExpr) {
        let x = self.cast(x, FLOAT);
        let whole = self.prelude_call("__equal_int", vec![x], span);
        let (st, w) = self.temp("w", whole);
        let none = is_none(w.clone());
        let value = TExpr::new(TK::Cond(none.clone().boxed(), int_lit(0, span).boxed(), unwrap(w, INT, false).boxed()), INT, span);
        let (st2, value) = self.temp("x", value);
        (vec![st, st2], not(none), value)
    }

    /// `counts == [1.0, 2.0]` and `ages.get("Ana") == 7.5` leave the ints on the other side as they are.
    fn ints_and_floats(&mut self, a: TExpr, b: TExpr) -> (TExpr, TExpr) {
        let inner = |s: &mut Self, t: Ty| match s.t.get(t) {
            TyK::Optional(x) => Some((false, s.kind(x))),
            TyK::List(x) => Some((true, s.kind(x))),
            TyK::Int(_) | TyK::Float(_) => Some((false, s.t.get(t))),
            _ => None,
        };
        let (Some((la, x)), Some((lb, y))) = (inner(self, a.ty), inner(self, b.ty)) else { return (a, b) };
        let swap = match (x, y) {
            _ if la != lb || self.cxr().env.is_std => return (a, b),
            (TyK::Int(IntKind::I64), TyK::Float(_)) => false,
            (TyK::Float(_), TyK::Int(IntKind::I64)) => true,
            _ => return (a, b),
        };
        let (a, b) = (self.only_read(a), self.only_read(b));
        match (la, swap) {
            (true, false) => (self.items_as(a, b.ty), b),
            (true, true) => {
                let b = self.items_as(b, a.ty);
                (a, b)
            }
            _ => (a, b),
        }
    }

    /// The type without the variables that say where its ints come from.
    pub(super) fn only_read(&mut self, x: TExpr) -> TExpr {
        if x.is_literal() || self.cxr().env.is_std {
            return x;
        }
        let ty = self.settle(x.ty);
        TExpr { ty, ..x }
    }

    /// `x in (y, z)`: an object is found without asking its `__eq__`, and so is a nan.
    fn equal_element(&mut self, x: TExpr, y: TExpr, span: Span) -> TExpr {
        let number = |s: &Self, t: &TExpr| matches!(s.t.kind_ref(t.ty), TyK::Float(_)) && !t.is_literal();
        let floats = number(self, &x) && number(self, &y);
        let objects = self.is_class(x.ty) && self.t.zonk(x.ty) == self.t.zonk(y.ty) && self.find_method(x.ty, "__eq__", Some(1)).is_some();
        if floats || objects {
            return self.prelude_call("__alike", vec![x, y], span);
        }
        self.cmp_typed(CmpOp::Eq, x, y, span)
    }

    pub(super) fn contained(&mut self, x: TExpr, c: TExpr, span: Span) -> TExpr {
        // `type(x) in kinds`
        let classes = |s: &mut Self| match s.kind(c.ty) {
            TyK::List(k) | TyK::Set(k) | TyK::Dict(k, _) => matches!(s.kind(k), TyK::Func(_, made) if s.is_class(made)),
            _ => false,
        };
        if matches!(self.t.kind_ref(x.ty), TyK::Str) && !self.cxr().env.is_std && classes(self) {
            return self.prelude_call("__has_kind", vec![c, x], span);
        }
        let (x, c) = match self.any_among(x, c, span) {
            Ok(found) => return found,
            Err(pair) => pair,
        };
        if let (TyK::Float(_), false) = (self.t.get(x.ty), self.cxr().env.is_std) {
            let of = match self.kind(c.ty) {
                TyK::List(t) | TyK::Set(t) | TyK::Dict(t, _) => Some(t),
                _ => self.long_tuple(c.ty),
            };
            if of.is_some_and(|t| matches!(self.kind(t), TyK::Int(IntKind::I64))) {
                return self.float_among_ints(x, c, span);
            }
        }
        match self.kind(c.ty) {
            TyK::Error => TExpr::error(span),
            TyK::Str => {
                let x = self.coerce(x, STR, &Why::Value);
                let (st, x) = self.hoist(x, "x");
                let at = builtin(Builtin::StrFind, vec![c, x, int_lit(0, span)], INT, span);
                block(st, binary(Op2::Ge, at, int_lit(0, span)))
            }
            TyK::Dict(k, _) => self.lookup_in(Builtin::DictHas, c, x, k, span),
            TyK::Set(k) => self.lookup_in(Builtin::SetHas, c, x, k, span),
            TyK::Tuple(ts) => {
                let (st, x) = self.hoist(x, "x");
                let (st2, c) = self.temp("t", c);
                let mut out: Option<TExpr> = None;
                let same = ts.iter().all(|t| self.join_types(ts[0], *t).is_some());
                for (i, t) in ts.iter().enumerate() {
                    // `"a" in (1, "a")`
                    if !same && self.join_types(x.ty, *t).is_none() {
                        continue;
                    }
                    let y = TExpr::new(TK::TupleField(c.clone().boxed(), i as u32), *t, span);
                    let t = self.equal_element(x.clone(), y, span);
                    out = Some(match out {
                        Some(o) => or(o, t),
                        None => t,
                    });
                }
                let mut ss = st;
                ss.push(st2);
                block(ss, out.unwrap_or(boolean(false, span)))
            }
            k => {
                if self.find_method(c.ty, "__contains__", Some(1)).is_some() {
                    let (st, x) = self.hoist(x, "x");
                    let r = self.method_call_typed(c, "__contains__", vec![x], span);
                    // `def __contains__(self, k): return self.items.get(k)`
                    let r = if self.strict { self.coerce(r, BOOL, &Why::Value) } else { self.truthy(r) };
                    return block(st, r);
                }
                if ["__iter__", "__next__"].iter().any(|m| self.find_method(c.ty, m, Some(0)).is_some()) || self.counts_up(c.ty) {
                    let (st, x) = self.hoist(x, "x");
                    let r = self.prelude_call("__found_in", vec![c, x], span);
                    return block(st, r);
                }
                if matches!(k, TyK::Var(_)) {
                    self.unknown_type(&c);
                    return TExpr::error(span);
                }
                let shown = self.show(c.ty);
                let d = Diag::error(
                    c.span,
                    format!("`in` does not work on `{shown}`"),
                    format!("`in` tidak bisa dipakai pada `{shown}`"),
                );
                let d = self.optional_help(d, &k);
                if matches!(k, TyK::Optional(_)) {
                    self.diag(d);
                    return TExpr::error(span);
                }
                let text = format!("argument of type '{}' is not iterable", self.python_name(c.ty));
                let r = self.mistake_with(vec![x, c], Raised::Type, text, d, span);
                self.mistake_as(r, BOOL)
            }
        }
    }

    /// The value goes into a variable if evaluating it later could be noticed.
    pub fn hoist(&mut self, x: TExpr, name: &str) -> (TBlock, TExpr) {
        if x.is_literal() {
            return (vec![], x);
        }
        let (st, r) = self.temp(name, x);
        (vec![st], r)
    }

    fn lookup_in(&mut self, op: Builtin, c: TExpr, x: TExpr, k: Ty, span: Span) -> TExpr {
        let x = self.coerce(x, k, &Why::Value);
        if matches!(x.kind, TK::Error) {
            return x;
        }
        let (st, x) = self.hoist(x, "x");
        block(st, builtin(op, vec![c, x], BOOL, span))
    }
}

/// `[1.5, 2]`: compared with a list of ints, it does not change them.
fn has_float(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::List(xs) if xs.iter().any(|x| matches!(x.kind, ExprKind::Float(_))))
}
