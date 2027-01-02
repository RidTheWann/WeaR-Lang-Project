//! Expressions.

use super::func::{Home, Kind as Keeps, Lower};
use super::place::Src;
use super::val::{Own, Regs, Val, Xs, X};
use crate::mir::*;
use crate::rt::Rt;
use wear_ir::*;

/// The constant behind a literal.
pub fn constant(n: i128) -> X {
    X::I(n as i64)
}

/// How a kind of integer lies in memory.
pub fn int_kind(k: IntKind) -> Kind {
    crate::layout::int_kind(k)
}

fn float(k: FloatKind) -> F {
    if k == FloatKind::F32 { F::F32 } else { F::F64 }
}

/// Every value of `from` is one of `to`, and looks the same in a register.
fn contains(to: IntKind, from: IntKind) -> bool {
    to.bits() == 64 || to.min() <= from.min() && from.max() <= to.max()
}

impl<'a> Lower<'a> {
    pub fn expr(&mut self, e: &'a Expr) -> Val {
        // Only the call itself is the last thing, not what it needs first.
        self.tail &= matches!(e.kind, ExprKind::Call(..) | ExprKind::CallVirtual { .. } | ExprKind::CallClosure(..));
        let s = self.source(e);
        self.fetch(s)
    }

    /// Everything that is not simply read from memory.
    pub fn compute(&mut self, e: &'a Expr) -> Val {
        let ty = e.ty;
        match &e.kind {
            ExprKind::Int(n) => Val::plain(ty, constant(*n)),
            ExprKind::Float(x) => match self.ty(ty) {
                Type::Float(FloatKind::F32) => Val::plain(ty, X::F(*x as f32 as f64, F::F32)),
                _ => Val::plain(ty, X::F(*x, F::F64)),
            },
            ExprKind::Bool(b) => Val::plain(ty, X::I(*b as i64)),
            ExprKind::Str(s) => Val::fixed(ty, self.text(s)),
            ExprKind::None => self.nothing(ty),
            ExprKind::Some(a) => {
                let v = self.expr(a);
                if self.u.t.is_ptr(ty) {
                    return Val { ty, ..v };
                }
                let v = self.unregister(v);
                let x = [X::I(1)].into_iter().chain(v.x.iter().copied()).collect();
                Val { ty, x, fixed: false, ..v }
            }
            ExprKind::FuncRef(f) => Val::fixed(ty, X::I(super::data::address(self.u.closure_of(*f)))),
            ExprKind::CurrentClosure => {
                let env = self.env.expect("only closures refer to themselves");
                Val { regs: Regs::Local, ..Val::new(ty, Xs::one(X::V(env)), Own::Borrowed) }
            }
            ExprKind::Closure { func, captures } => self.closure(e, *func, captures),
            ExprKind::Unary(op, a) => self.unary(e, *op, a),
            ExprKind::Binary(op, ..) if op.is_comparison() => self.truth(e),
            ExprKind::Binary(op, a, b) => {
                let vals = self.reads2(a, b);
                let x = self.arith(*op, a.ty, vals[0].x[0], vals[1].x[0], self.loc(e.span), None);
                // `x // 1` is `x` itself.
                let regs = vals.iter().find(|v| v.x[0] == x).map_or(Regs::Fresh, |v| v.regs);
                Val { regs, ..Val::plain(ty, x) }
            }
            ExprKind::And(..) | ExprKind::Or(..) => self.logic(e),
            ExprKind::Cond(c, a, b) => self.conditional(e, c, a, b),
            ExprKind::Block(stmts, value) => self.block_expr(e, stmts, value),
            ExprKind::Cast(a) => {
                let v = self.expr(a);
                let x = self.cast(a.ty, ty, v.x[0]);
                Val { regs: if x == v.x[0] { v.regs } else { Regs::Fresh }, ..Val::plain(ty, x) }
            }
            ExprKind::IsInstance(..) | ExprKind::IsNone(_) => self.truth(e),
            ExprKind::Call(f, args) => self.call(e, *f, args),
            ExprKind::CallVirtual(s, args) => self.call_virtual(e, *s, args),
            ExprKind::CallClosure(callee, args) => self.call_closure(e, callee, args),
            ExprKind::CallExtern(x, args) => self.call_extern(e, *x, args),
            ExprKind::Builtin(b, args) => self.builtin(e, *b, args),
            ExprKind::New(c) => {
                let p = self.new_object(*c, None);
                let v = Val::new(ty, Xs::one(X::V(p)), Own::Owned);
                self.spill(v)
            }
            ExprKind::StructLit(_, args) | ExprKind::TupleLit(args) => self.parts(ty, args),
            ExprKind::EnumLit(id, variant, args) => self.enum_literal(ty, *id, *variant, args),
            ExprKind::ListLit(items) => self.list_literal(e, items),
            ExprKind::SetLit(items) => self.table_literal(e, items.iter().map(|k| (k, None)).collect()),
            ExprKind::DictLit(pairs) => self.table_literal(e, pairs.iter().map(|(k, v)| (k, Some(v))).collect()),
            ExprKind::EnumTag(a) => {
                if !self.u.t.is_ptr(a.ty) {
                    let v = self.expr(a);
                    return Val { ty, ..v };
                }
                let v = self.expr(a);
                let v = self.read(v);
                let at = self.o.at(v.x[0], 4);
                let tag = self.o.b.load(Kind::U32, at, Mem::Const);
                self.release_holds(&v.holds);
                Val::plain(ty, X::V(tag))
            }
            _ => unreachable!("read from memory: {:?}", e.kind),
        }
    }

    pub fn text(&mut self, s: &str) -> X {
        X::I(super::data::address(self.u.data.borrow_mut().text(s)))
    }

    pub fn reads2(&mut self, a: &'a Expr, b: &'a Expr) -> Vec<Val> {
        use super::func::{After, Mode};
        self.seq(&[(a, Mode::Read), (b, Mode::Read)], After::default())
    }

    /// Value made of owned parts.
    fn parts(&mut self, ty: TypeId, args: &'a [Expr]) -> Val {
        use super::func::{After, Mode};
        let items: Vec<_> = args.iter().map(|a| (a, Mode::Own)).collect();
        let vals = self.seq(&items, After::default());
        let mut r = Val::new(ty, Xs::new(), if self.is_rc(ty) { Own::Owned } else { Own::None });
        for v in &vals {
            for x in self.take(v).iter() {
                r.x.push(*x);
            }
            r.regs = r.regs.max(v.regs);
            r.uses.extend(&v.uses);
        }
        r
    }

    // ----------------------------------------------------------- functions

    fn closure(&mut self, e: &'a Expr, func: FuncId, captures: &[LocalId]) -> Val {
        let target = &self.u.p.funcs[func.0 as usize];
        let mut args: Vec<(Option<std::rc::Rc<crate::layout::Layout>>, Xs)> = vec![];
        for (i, c) in captures.iter().enumerate() {
            let info = self.info(*c);
            if let Home::Cell(p) = info.home {
                self.o.b.inst(Inst::Retain { p, null: false, fixed: false });
                args.push((None, Xs::one(X::V(p))));
                continue;
            }
            let ty = self.local_type(*c);
            let l = self.layout(ty);
            let (x, regs) = match info.home {
                Home::Regs(x) => (x, if self.f.locals[c.0 as usize].mutated { Regs::Mutable } else { Regs::Local }),
                Home::Slot(s) => (self.o.load(&l, Addr::slot(s, 0), Mem::Slot), Regs::Fresh),
                Home::Place(p) => (self.o.load(&l, Addr::v(p, 0), Mem::Any), Regs::Fresh),
                Home::Cell(_) => unreachable!(),
            };
            let mut v = Val { regs, ..Val::new(ty, x, Own::None) };
            if self.is_rc(ty) {
                v.own = Own::Borrowed;
                if matches!(info.kind, Keeps::Owned(_)) && self.last.is_last_capture(e, i) {
                    v.movable = Some(*c);
                }
                v = self.own(v);
            }
            args.push((Some(l), self.take(&v)));
        }
        let object = self.u.lay.closure(target);
        let p = self.o.alloc(object.size);
        self.o.b.store(Kind::U32, Addr::v(p, 0), Opnd::I(1), Mem::Const);
        let code = self.o.reg(X::S(Sym::Fun(func.0)));
        self.o.b.store(Kind::I64, Addr::v(p, 8), Opnd::V(code), Mem::Const);
        let drop = self.u.drop_closure(func);
        let drop = self.o.reg(X::S(drop));
        self.o.b.store(Kind::I64, Addr::v(p, 16), Opnd::V(drop), Mem::Const);
        for ((l, x), off) in args.iter().zip(&object.fields) {
            let a = Addr::v(p, *off as i32);
            match l {
                Some(l) => self.o.store(l, a, x, Mem::Const),
                None => self.o.store_x(Kind::I64, a, x[0], Mem::Const),
            }
        }
        Val::new(e.ty, Xs::one(X::V(p)), Own::Owned)
    }

    // ------------------------------------------------------------- numbers

    fn unary(&mut self, e: &'a Expr, op: UnOp, a: &'a Expr) -> Val {
        if op == UnOp::Not {
            return self.truth(e);
        }
        let v = self.expr(a);
        let x = match (self.ty(a.ty), v.x[0]) {
            (Type::Int(k), X::I(n)) => X::I(wrap(*k, if op == UnOp::Neg { n.wrapping_neg() } else { !n })),
            (Type::Int(k), x) => {
                let a = self.o.reg(x);
                let d = self.o.b.int();
                let w = if k.bits() == 64 { W::W64 } else { W::W32 };
                self.o.b.inst(if op == UnOp::Neg { Inst::Neg { w, d, a } } else { Inst::Not { w, d, a } });
                X::V(self.narrow(*k, d, None))
            }
            (Type::Float(_), X::F(f, w)) => X::F(-f, w),
            (Type::Float(k), x) => {
                let a = self.o.reg(x);
                let d = self.o.b.float();
                self.o.b.inst(Inst::FloatFn { op: FloatFn::Neg, w: float(*k), d, a });
                X::V(d)
            }
            (other, _) => unreachable!("{op:?} on {other:?}"),
        };
        Val::plain(e.ty, x)
    }

    /// The result of a 32-bit operation as a value of a kind.
    fn narrow(&mut self, k: IntKind, a: V, d: Option<V>) -> V {
        if matches!(k, IntKind::I64 | IntKind::U64 | IntKind::U32) && d.is_none() {
            return a;
        }
        let d = d.unwrap_or_else(|| self.o.b.int());
        match k {
            IntKind::I64 | IntKind::U64 | IntKind::U32 => self.o.b.inst(Inst::Mov { d, s: a }),
            k => self.o.b.inst(Inst::Ext { k: int_kind(k), d, a }),
        }
        d
    }

    /// A binary operation on primitive operands. `d`: the register for the result, if that is known.
    pub fn arith(&mut self, op: BinOp, ty: TypeId, a: X, b: X, loc: u32, d: Option<V>) -> X {
        match self.ty(ty) {
            Type::Int(k) => self.int_arith(op, *k, a, b, loc, d),
            Type::Float(k) => self.float_arith(op, *k, a, b, d),
            other => unreachable!("{op:?} on {other:?}"),
        }
    }

    fn int_arith(&mut self, op: BinOp, k: IntKind, a: X, b: X, loc: u32, d: Option<V>) -> X {
        if let (X::I(x), X::I(y)) = (a, b) {
            if let Some(n) = fold(op, k, x, y) {
                return X::I(n);
            }
        }
        let simple = match op {
            BinOp::Add => Some(IntOp::Add),
            BinOp::Sub => Some(IntOp::Sub),
            BinOp::Mul => Some(IntOp::Mul),
            BinOp::BitAnd => Some(IntOp::And),
            BinOp::BitOr => Some(IntOp::Or),
            BinOp::BitXor => Some(IntOp::Xor),
            _ => None,
        };
        if let Some(mut op) = simple {
            let (mut a, mut b) = (a, b);
            if op != IntOp::Sub && matches!(a, X::I(_)) {
                std::mem::swap(&mut a, &mut b);
            }
            if let (IntOp::Mul, X::I(n)) = (op, b) {
                if n > 0 && (n as u64).is_power_of_two() {
                    (op, b) = (IntOp::Shl, X::I(n.trailing_zeros() as i64));
                }
            }
            let (x, y) = (self.o.reg(a), self.o.opnd(b));
            // The bits of two extended values give an extended value again.
            let bits = matches!(op, IntOp::And | IntOp::Or | IntOp::Xor);
            let w = if bits || k.bits() == 64 { W::W64 } else { W::W32 };
            let direct = bits || matches!(k, IntKind::I64 | IntKind::U64 | IntKind::U32);
            let r = d.filter(|_| direct).unwrap_or_else(|| self.o.b.int());
            self.o.b.inst(Inst::Bin { op, w, d: r, a: x, b: y });
            return X::V(if direct { r } else { self.narrow(k, r, d) });
        }
        match (op, b) {
            (BinOp::FloorDiv | BinOp::Mod, X::I(n)) if n != 0 && n != -1 => {
                if let Some(x) = self.divide(op, k, a, n) {
                    return x;
                }
            }
            (BinOp::Shl, X::I(n)) if n >= 0 => {
                if n >= k.bits() as i64 {
                    return X::I(0);
                }
                let a = self.o.reg(a);
                let w = if k.bits() == 64 { W::W64 } else { W::W32 };
                let r = self.o.b.bin(IntOp::Shl, w, a, Opnd::I(n as i32));
                return X::V(self.narrow(k, r, None));
            }
            (BinOp::Shr, X::I(n)) if n >= 0 => {
                let a = self.o.reg(a);
                let most = k.bits() as i64 - 1;
                if !k.signed() && n > most {
                    return X::I(0);
                }
                let op = if k.signed() { IntOp::Sar } else { IntOp::Shr };
                return X::V(self.o.b.bin(op, W::W64, a, Opnd::I(n.min(most) as i32)));
            }
            _ => {}
        }
        let (a, b, d) = (self.o.reg(a), self.o.reg(b), self.o.b.int());
        self.o.b.inst(match op {
            BinOp::FloorDiv => Inst::Div { op: DivOp::Floor, k, d, a, b, loc },
            BinOp::Mod => Inst::Div { op: DivOp::Mod, k, d, a, b, loc },
            BinOp::Shl => Inst::Shift { left: true, k, d, a, n: b, loc },
            BinOp::Shr => Inst::Shift { left: false, k, d, a, n: b, loc },
            other => unreachable!("{other:?}"),
        });
        X::V(d)
    }

    /// Division by a constant that is neither 0 nor -1, rounded down.
    fn divide(&mut self, op: BinOp, k: IntKind, a: X, n: i64) -> Option<X> {
        let floor = op == BinOp::FloorDiv;
        let positive = if k == IntKind::U64 { n as u64 } else { u64::try_from(n).ok()? };
        let a = self.o.reg(a);
        if positive.is_power_of_two() {
            let shift = positive.trailing_zeros() as i32;
            return Some(X::V(if floor {
                let op = if k.signed() { IntOp::Sar } else { IntOp::Shr };
                if shift == 0 { a } else { self.o.b.bin(op, W::W64, a, Opnd::I(shift)) }
            } else {
                let mask = self.o.opnd(X::I((positive - 1) as i64));
                self.o.b.bin(IntOp::And, W::W64, a, mask)
            }));
        }
        // All other kinds have values below 2^63, or above -2^63 - 1.
        if k == IntKind::U64 {
            return None;
        }
        let (magic, shift) = magic(positive);
        // For a negative x, the quotient rounded down is that of ~x with all bits turned.
        let sign = k.signed().then(|| self.o.b.bin(IntOp::Sar, W::W64, a, Opnd::I(63)));
        let x = match sign {
            Some(s) => self.o.b.bin(IntOp::Xor, W::W64, a, Opnd::V(s)),
            None => a,
        };
        let m = self.o.reg(X::I(magic as i64));
        let high = self.o.b.int();
        self.o.b.inst(Inst::MulHigh { signed: false, d: high, a: x, b: m });
        let mut q = high;
        if shift > 0 {
            q = self.o.b.bin(IntOp::Shr, W::W64, q, Opnd::I(shift));
        }
        if let Some(s) = sign {
            q = self.o.b.bin(IntOp::Xor, W::W64, q, Opnd::V(s));
        }
        if floor {
            return Some(X::V(q));
        }
        let n = self.o.opnd(X::I(n));
        let whole = self.o.b.bin(IntOp::Mul, W::W64, q, n);
        Some(X::V(self.o.b.bin(IntOp::Sub, W::W64, a, Opnd::V(whole))))
    }

    fn float_arith(&mut self, op: BinOp, k: FloatKind, a: X, b: X, d: Option<V>) -> X {
        let simple = match op {
            BinOp::Add => Some(FloatOp::Add),
            BinOp::Sub => Some(FloatOp::Sub),
            BinOp::Mul => Some(FloatOp::Mul),
            BinOp::Div => Some(FloatOp::Div),
            _ => None,
        };
        if let Some(op) = simple {
            let (a, b) = (self.o.reg(a), self.o.reg(b));
            let d = d.unwrap_or_else(|| self.o.b.float());
            self.o.b.inst(Inst::FloatBin { op, w: float(k), d, a, b });
            return X::V(d);
        }
        let f = if op == BinOp::Mod { Rt::wr_fmod_floor } else { Rt::wr_fdiv_floor };
        let wide = |l: &mut Self, x: X| match x {
            X::F(f, _) => X::F(f, F::F64),
            x if k == FloatKind::F32 => X::V(l.resize(x, F::F64)),
            x => x,
        };
        let (a, b) = (wide(self, a), wide(self, b));
        let args = self.o.args(&[a, b]);
        let r = self.o.b.float();
        self.o.b.call(Callee::Sym(f.sym()), args, vec![r], false);
        X::V(if k == FloatKind::F32 { self.resize(X::V(r), F::F32) } else { r })
    }

    fn resize(&mut self, x: X, to: F) -> V {
        let a = self.o.reg(x);
        let d = self.o.b.float();
        self.o.b.inst(Inst::FloatToFloat { to, d, a });
        d
    }

    /// A float of any width as `f64`.
    pub fn to_f64(&mut self, x: X, ty: TypeId) -> X {
        match (x, self.ty(ty)) {
            (X::F(f, _), _) => X::F(f, F::F64),
            (x, Type::Float(FloatKind::F32)) => X::V(self.resize(x, F::F64)),
            (x, _) => x,
        }
    }

    /// The `f64` result of a function as a value of type `ty`.
    pub fn from_f64(&mut self, v: V, ty: TypeId) -> X {
        X::V(if *self.ty(ty) == Type::Float(FloatKind::F32) { self.resize(X::V(v), F::F32) } else { v })
    }

    pub fn cast(&mut self, from: TypeId, to: TypeId, x: X) -> X {
        let (from, to) = (self.ty(from), self.ty(to));
        match (from, to) {
            (Type::Float(k), Type::Bool) => {
                let (a, b) = (self.o.reg(x), self.o.reg(X::F(0.0, float(*k))));
                self.set(Cmp::Float { cc: Fcc::Ne, w: float(*k), a, b })
            }
            (Type::Bool, Type::Bool) => x,
            (_, Type::Bool) => match x {
                X::I(n) => X::I((n != 0) as i64),
                x => {
                    let a = self.o.reg(x);
                    self.set(Cmp::Int { cc: Cc::Ne, w: W::W64, a, b: Opnd::I(0) })
                }
            },
            (Type::Float(f), Type::Int(k)) => {
                let a = self.o.reg(x);
                let d = self.o.b.int();
                self.o.b.inst(Inst::FloatToInt { k: *k, w: float(*f), d, a });
                X::V(d)
            }
            (Type::Int(a), Type::Int(k)) => match x {
                X::I(n) => X::I(wrap(*k, n)),
                x if contains(*k, *a) => x,
                x => {
                    let a = self.o.reg(x);
                    let d = self.o.b.int();
                    self.o.b.inst(Inst::Ext { k: int_kind(*k), d, a });
                    X::V(d)
                }
            },
            // `bool`, plain enums
            (_, Type::Int(_)) => x,
            (Type::Float(a), Type::Float(b)) => match x {
                X::F(f, _) => X::F(if *b == FloatKind::F32 { f as f32 as f64 } else { f }, float(*b)),
                x if a == b => x,
                x => X::V(self.resize(x, float(*b))),
            },
            (from, Type::Float(k)) => {
                let signed = *from != Type::Int(IntKind::U64);
                if let X::I(n) = x {
                    let f = match (signed, k) {
                        (true, FloatKind::F64) => n as f64,
                        (false, FloatKind::F64) => n as u64 as f64,
                        (true, FloatKind::F32) => n as f32 as f64,
                        (false, FloatKind::F32) => n as u64 as f32 as f64,
                    };
                    return X::F(f, float(*k));
                }
                let a = self.o.reg(x);
                let d = self.o.b.float();
                self.o.b.inst(Inst::IntToFloat { signed, w: float(*k), d, a });
                X::V(d)
            }
            (from, to) => unreachable!("cast from {from:?} to {to:?}"),
        }
    }

    /// A condition as a `bool`.
    pub fn set(&mut self, c: Cmp) -> X {
        let d = self.o.b.int();
        self.o.b.inst(Inst::Set { d, c });
        X::V(d)
    }

    // ---------------------------------------------------------- conditions

    /// The value of a comparison or another test.
    fn truth(&mut self, e: &'a Expr) -> Val {
        let x = match self.test(e) {
            Test::Const(b) => X::I(b as i64),
            Test::Cmp(c) => self.set(c),
        };
        Val::plain(e.ty, x)
    }

    /// Evaluates a condition up to the comparison, without anything left to release.
    pub fn test(&mut self, e: &'a Expr) -> Test {
        match &e.kind {
            ExprKind::Bool(b) => Test::Const(*b),
            ExprKind::Unary(UnOp::Not, a) => self.test(a).negate(),
            ExprKind::Binary(op, a, b) if op.is_comparison() => self.compare(*op, a, b),
            ExprKind::IsNone(a) => {
                let ptr = self.u.t.is_ptr(a.ty);
                match self.source(a) {
                    Src::Mem(a, mem, info) if info.holds.is_empty() => {
                        let k = if ptr { Kind::I64 } else { Kind::U8 };
                        Test::Cmp(Cmp::Mem { cc: Cc::Eq, k, a, b: Opnd::I(0), mem })
                    }
                    s => {
                        let v = self.fetch(s);
                        let v = self.read(v);
                        let x = v.x[0];
                        self.release_holds(&v.holds);
                        match x {
                            X::I(n) => Test::Const(n == 0),
                            x => {
                                let a = self.o.reg(x);
                                let w = if ptr { W::W64 } else { W::W32 };
                                Test::Cmp(Cmp::Int { cc: Cc::Eq, w, a, b: Opnd::I(0) })
                            }
                        }
                    }
                }
            }
            ExprKind::IsInstance(a, c) => self.is_instance(a, *c),
            ExprKind::Builtin(Builtin::RefEq, args) => self.ref_eq(args),
            _ => match self.source(e) {
                Src::Mem(a, mem, info) if info.holds.is_empty() => {
                    Test::Cmp(Cmp::Mem { cc: Cc::Ne, k: Kind::U8, a, b: Opnd::I(0), mem })
                }
                s => {
                    let v = self.fetch(s);
                    self.test_value(v.x[0])
                }
            },
        }
    }

    pub fn test_value(&mut self, x: X) -> Test {
        match x {
            X::I(n) => Test::Const(n != 0),
            x => {
                let a = self.o.reg(x);
                Test::Cmp(Cmp::Int { cc: Cc::Ne, w: W::W32, a, b: Opnd::I(0) })
            }
        }
    }

    fn compare(&mut self, op: BinOp, a: &'a Expr, b: &'a Expr) -> Test {
        if let Type::Float(k) = self.ty(a.ty) {
            let vals = self.reads2(a, b);
            let (a, b) = (self.o.reg(vals[0].x[0]), self.o.reg(vals[1].x[0]));
            let cc = match op {
                BinOp::Eq => Fcc::Eq,
                BinOp::Ne => Fcc::Ne,
                BinOp::Lt => Fcc::Lt,
                BinOp::Le => Fcc::Le,
                BinOp::Gt => Fcc::Gt,
                _ => Fcc::Ge,
            };
            return Test::Cmp(Cmp::Float { cc, w: float(*k), a, b });
        }
        let unsigned = *self.ty(a.ty) == Type::Int(IntKind::U64);
        let cc = match (op, unsigned) {
            (BinOp::Eq, _) => Cc::Eq,
            (BinOp::Ne, _) => Cc::Ne,
            (BinOp::Lt, false) => Cc::Lt,
            (BinOp::Le, false) => Cc::Le,
            (BinOp::Gt, false) => Cc::Gt,
            (_, false) => Cc::Ge,
            (BinOp::Lt, true) => Cc::B,
            (BinOp::Le, true) => Cc::Be,
            (BinOp::Gt, true) => Cc::A,
            (_, true) => Cc::Ae,
        };
        // A constant on the right can be compared with memory.
        if let ExprKind::Int(n) = b.kind {
            if let (Some(n), Type::Int(k)) = (i32::try_from(n).ok(), self.ty(a.ty)) {
                let s = self.source(a);
                if let Src::Mem(a, mem, info) = s {
                    let k = int_kind(*k);
                    if info.holds.is_empty() && matches!(k, Kind::U8 | Kind::I32 | Kind::U32 | Kind::I64) {
                        // `U32` and `U8` are compared without sign, like the registers they would be loaded to.
                        let cc = if matches!(k, Kind::U8 | Kind::U32) { without_sign(cc) } else { cc };
                        if n >= 0 || matches!(k, Kind::I32 | Kind::I64) {
                            return Test::Cmp(Cmp::Mem { cc, k, a, b: Opnd::I(n), mem });
                        }
                    }
                    let v = self.fetch(Src::Mem(a, mem, info));
                    return self.compare_values(cc, v.x[0], X::I(n as i64));
                }
                let v = self.fetch(s);
                return self.compare_values(cc, v.x[0], X::I(n as i64));
            }
        }
        let vals = self.reads2(a, b);
        self.compare_values(cc, vals[0].x[0], vals[1].x[0])
    }

    pub fn compare_values(&mut self, cc: Cc, a: X, b: X) -> Test {
        match (a, b) {
            (X::I(a), X::I(b)) => Test::Const(match cc {
                Cc::Eq => a == b,
                Cc::Ne => a != b,
                Cc::Lt => a < b,
                Cc::Le => a <= b,
                Cc::Gt => a > b,
                Cc::Ge => a >= b,
                Cc::B => (a as u64) < b as u64,
                Cc::Be => a as u64 <= b as u64,
                Cc::A => a as u64 > b as u64,
                Cc::Ae => a as u64 >= b as u64,
            }),
            (X::I(_), b) => {
                let (b, a) = (self.o.reg(b), self.o.opnd(a));
                Test::Cmp(Cmp::Int { cc: cc.swap(), w: W::W64, a: b, b: a })
            }
            (a, b) => {
                let (a, b) = (self.o.reg(a), self.o.opnd(b));
                Test::Cmp(Cmp::Int { cc, w: W::W64, a, b })
            }
        }
    }

    fn is_instance(&mut self, a: &'a Expr, c: ClassId) -> Test {
        let v = self.expr(a);
        let v = self.read(v);
        let p = self.o.reg(v.x[0]);
        let (lo, hi) = (self.u.t.cid[c.0 as usize], self.u.t.last[c.0 as usize]);
        let nullable = matches!(self.ty(a.ty), Type::Optional(_));
        if !nullable {
            let cid = self.o.b.load(Kind::U32, Addr::v(p, 4), Mem::Const);
            self.release_holds(&v.holds);
            return Test::Cmp(self.in_range(cid, lo, hi));
        }
        // No class has the number that `none` gets.
        let (some, end, r) = (self.o.b.block(), self.o.b.block(), self.o.b.int());
        self.o.set(r, X::I(u32::MAX as i64));
        self.o.b.branch(Cmp::Int { cc: Cc::Ne, w: W::W64, a: p, b: Opnd::I(0) }, some, end);
        self.o.b.begin(some);
        self.o.b.inst(Inst::Load { d: r, k: Kind::U32, a: Addr::v(p, 4), mem: Mem::Const });
        self.o.b.jump(end);
        self.o.b.begin(end);
        self.release_holds(&v.holds);
        Test::Cmp(self.in_range(r, lo, hi))
    }

    /// A class number is one of `lo..=hi`.
    pub fn in_range(&mut self, cid: V, lo: u32, hi: u32) -> Cmp {
        if lo == hi {
            return Cmp::Int { cc: Cc::Eq, w: W::W32, a: cid, b: Opnd::I(lo as i32) };
        }
        let a = if lo == 0 { cid } else { self.o.b.bin(IntOp::Sub, W::W32, cid, Opnd::I(lo as i32)) };
        Cmp::Int { cc: Cc::Be, w: W::W32, a, b: Opnd::I((hi - lo) as i32) }
    }

    /// Goes to `yes` or `no`.
    pub fn cond(&mut self, e: &'a Expr, yes: B, no: B) {
        match &e.kind {
            ExprKind::Unary(UnOp::Not, a) => return self.cond(a, no, yes),
            ExprKind::And(a, b) | ExprKind::Or(a, b) => {
                let second = self.o.b.block();
                if matches!(e.kind, ExprKind::And(..)) {
                    self.cond(a, second, no);
                } else {
                    self.cond(a, yes, second);
                }
                if self.dead {
                    return;
                }
                self.o.b.begin(second);
                self.open();
                self.cond(b, yes, no);
                self.dead = true;
                self.close(); // nothing is alive any more
                self.dead = false;
                return;
            }
            ExprKind::Builtin(Builtin::StrEq, args) => {
                if let Some(t) = self.str_eq_test(&args[0], &args[1], no) {
                    match t {
                        Test::Const(b) => self.o.b.jump(if b { yes } else { no }),
                        Test::Cmp(c) => self.o.b.branch(c, yes, no),
                    }
                    return;
                }
            }
            _ => {}
        }
        match self.test(e) {
            Test::Const(b) => self.o.b.jump(if b { yes } else { no }),
            Test::Cmp(c) => self.o.b.branch(c, yes, no),
        }
    }

    fn logic(&mut self, e: &'a Expr) -> Val {
        let (ExprKind::And(a, b) | ExprKind::Or(a, b)) = &e.kind else { unreachable!() };
        let and = matches!(e.kind, ExprKind::And(..));
        // The first operand decides, or the second one is the result.
        let (second, end, r) = (self.o.b.block(), self.o.b.block(), self.o.b.int());
        self.o.set(r, X::I(!and as i64));
        if and {
            self.cond(a, second, end);
        } else {
            self.cond(a, end, second);
        }
        self.o.b.begin(second);
        self.open();
        let v = self.expr(b);
        if !self.dead {
            self.o.set(r, v.x[0]);
        }
        self.close();
        self.o.b.jump(end);
        self.o.b.begin(end);
        self.dead = false;
        Val::plain(e.ty, X::V(r))
    }

    /// Both can be evaluated without doing anything.
    fn is_trivial(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) => true,
            ExprKind::Local(l) => {
                let plain = matches!(self.locals[l.0 as usize].as_ref().map(|i| &i.home), Some(Home::Regs(x)) if x.len() == 1);
                plain && !self.is_rc(e.ty)
            }
            _ => false,
        }
    }

    fn conditional(&mut self, e: &'a Expr, c: &'a Expr, a: &'a Expr, b: &'a Expr) -> Val {
        if self.is_trivial(a) && self.is_trivial(b) && !matches!(c.kind, ExprKind::And(..) | ExprKind::Or(..)) {
            let (va, vb) = (self.expr(a), self.expr(b));
            // The condition can only change locals inside of a `Block`.
            if self.flags(c) & wear_backend_c::effects::WL == 0 {
                let c = match self.test(c) {
                    Test::Const(c) => return if c { va } else { vb },
                    Test::Cmp(c) => c,
                };
                let (a, b) = (self.o.reg(va.x[0]), self.o.reg(vb.x[0]));
                let class = self.layout(e.ty).leaves[0].kind.class();
                let d = self.o.b.v(class);
                self.o.b.inst(Inst::Select { d, c, a, b });
                return Val::plain(e.ty, X::V(d));
            }
        }
        let (yes, no) = (self.o.b.block(), self.o.b.block());
        self.cond(c, yes, no);
        self.choose(e.ty, yes, no, a, b)
    }

    /// The value of `a` after block `yes`, or of `b` after block `no`.
    fn choose(&mut self, ty: TypeId, yes: B, no: B, a: &'a Expr, b: &'a Expr) -> Val {
        let end = self.o.b.block();
        let l = self.layout(ty);
        let r: Vec<V> = l.leaves.iter().map(|l| self.o.b.v(l.kind.class())).collect();
        let was_dead = self.dead;
        let mut done: Vec<(Val, B)> = vec![];
        let mut reached = false;
        let (mut delayed, mut slots, mut uses, mut fixed) = (true, vec![], vec![], true);
        for (start, e) in [(yes, a), (no, b)] {
            self.o.b.begin(start);
            self.dead = was_dead;
            self.open();
            let v = self.expr(e);
            if self.dead {
                self.close();
                continue;
            }
            reached = true;
            // A borrowed value can stay so if the other one is borrowed too.
            let borrowed = v.own == Own::Borrowed && v.holds.is_empty() && v.temp.is_none() && v.movable.is_none();
            let v = if borrowed && delayed || v.own == Own::None {
                v
            } else {
                delayed = false;
                let v = self.own(v);
                let x = self.take(&v);
                Val { x, temp: None, holds: vec![], ..v }
            };
            slots.extend(&v.slots);
            uses.extend(&v.uses);
            fixed &= v.fixed;
            self.close();
            done.push((v, self.o.b.current()));
        }
        for (v, at) in &done {
            self.o.b.resume(*at);
            if !delayed && v.own == Own::Borrowed && !v.fixed {
                self.o.retain(&l, &v.x);
            }
            for (d, x) in r.iter().zip(v.x.iter()) {
                self.o.set(*d, *x);
            }
            self.o.b.jump(end);
        }
        self.o.b.begin(end);
        self.dead = !reached || was_dead;
        if !reached {
            return self.nothing(ty);
        }
        let x: Xs = r.iter().map(|v| X::V(*v)).collect();
        if !self.is_rc(ty) {
            return Val::new(ty, x, Own::None);
        }
        if delayed {
            return Val { slots, uses, fixed, ..Val::new(ty, x, Own::Borrowed) };
        }
        let v = Val::new(ty, x, Own::Owned);
        self.spill(v)
    }

    fn block_expr(&mut self, e: &'a Expr, stmts: &'a [Stmt], value: &'a Expr) -> Val {
        if stmts.is_empty() {
            return self.expr(value);
        }
        self.open();
        self.stmts(stmts);
        if self.dead {
            self.close();
            return self.nothing(e.ty);
        }
        let v = self.expr(value);
        if self.dead || v.own == Own::None {
            self.close();
            return v;
        }
        let v = self.own(v);
        let v = self.copy(v);
        let x = self.take(&v);
        self.close();
        let v = Val::new(e.ty, x, Own::Owned);
        if v.x.iter().all(|x| matches!(x, X::I(_))) { Val { fixed: true, ..v } } else { self.spill(v) }
    }

    /// The register class of a type with one leaf.
    pub fn leaf_kind(&self, ty: TypeId) -> Kind {
        self.layout(ty).leaves[0].kind
    }
}

/// A condition that was evaluated up to the comparison.
#[derive(Clone, Copy)]
pub enum Test {
    Const(bool),
    Cmp(Cmp),
}

impl Test {
    pub fn negate(self) -> Test {
        match self {
            Test::Const(b) => Test::Const(!b),
            Test::Cmp(c) => Test::Cmp(c.negate()),
        }
    }
}

fn without_sign(cc: Cc) -> Cc {
    match cc {
        Cc::Lt => Cc::B,
        Cc::Le => Cc::Be,
        Cc::Gt => Cc::A,
        Cc::Ge => Cc::Ae,
        cc => cc,
    }
}

/// The low bits of `n` as a value of a kind, extended to 64 bits.
pub fn wrap(k: IntKind, n: i64) -> i64 {
    match k {
        IntKind::I8 => n as i8 as i64,
        IntKind::I16 => n as i16 as i64,
        IntKind::I32 => n as i32 as i64,
        IntKind::I64 | IntKind::U64 => n,
        IntKind::U8 => n as u8 as i64,
        IntKind::U16 => n as u16 as i64,
        IntKind::U32 => n as u32 as i64,
    }
}

/// Result of an operation on constants.
fn fold(op: BinOp, k: IntKind, a: i64, b: i64) -> Option<i64> {
    Some(wrap(k, match op {
        BinOp::Add => a.wrapping_add(b),
        BinOp::Sub => a.wrapping_sub(b),
        BinOp::Mul => a.wrapping_mul(b),
        BinOp::BitAnd => a & b,
        BinOp::BitOr => a | b,
        BinOp::BitXor => a ^ b,
        BinOp::Shl if (0..k.bits() as i64).contains(&b) => a.wrapping_shl(b as u32),
        _ => return None,
    }))
}

/// `x / n` is the high half of `x * magic`, shifted right, for all `x` below 2^63. `n` is no power of two.
fn magic(n: u64) -> (u64, i32) {
    // With `2^(63 + bits) / n` rounded up the error stays below what x < 2^63 can show.
    let bits = 64 - n.leading_zeros(); // 2^(bits - 1) < n < 2^bits
    let p = 63 + bits;
    let m = ((1u128 << p) / n as u128 + 1) as u64;
    (m, p as i32 - 64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lower::emit::{fits, float_width};

    #[test]
    fn division_by_multiplication() {
        let divide = |x: u64, n: u64| {
            let (m, s) = magic(n);
            ((x as u128 * m as u128) >> 64) as u64 >> s
        };
        let mut r = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            r ^= r << 13;
            r ^= r >> 7;
            r ^= r << 17;
            r
        };
        for round in 0..200_000 {
            let n = (next() >> (1 + next() % 62)).max(3);
            if n.is_power_of_two() {
                continue;
            }
            let near = (i64::MAX as u64 / n) * n;
            for x in [0, 1, n - 1, n, n + 1, next() >> 1, i64::MAX as u64, near, near - 1, next() >> (1 + round % 60)] {
                let x = x & i64::MAX as u64;
                assert_eq!(divide(x, n), x / n, "{x} / {n}");
            }
        }
    }

    #[test]
    fn widths_of_floats() {
        assert!(float_width(Kind::F32) == F::F32 && fits(i64::MAX).is_none());
    }
}
