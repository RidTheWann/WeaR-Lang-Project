//! Arithmetic.

use super::cold::{Message, Slow};
use super::*;
use crate::ra::int;

/// The register a comparison or a correction works with in the rare path of a division.
fn width(k: IntKind) -> W {
    if k.bits() == 64 { W::W64 } else { W::W32 }
}

/// How a value of this kind is extended.
pub fn kind_of(k: IntKind) -> Kind {
    match k {
        IntKind::I8 => Kind::I8,
        IntKind::I16 => Kind::I16,
        IntKind::I32 => Kind::I32,
        IntKind::I64 | IntKind::U64 => Kind::I64,
        IntKind::U8 => Kind::U8,
        IntKind::U16 => Kind::U16,
        IntKind::U32 => Kind::U32,
    }
}

impl Enc<'_> {
    /// The flags now say how `r` compares with 0. `logic`: also for comparisons with an order, not only the sign.
    fn flags_of(&mut self, r: Reg, w: W, logic: bool) {
        self.flags = Some((self.a.here(), r, w, logic));
    }

    pub fn bin(&mut self, op: IntOp, w: W, d: V, a: V, b: Opnd) {
        let b = match (self.imm(b, w), b) {
            (Some(n), _) => Opnd::I(n),
            (_, b) => b,
        };
        // A value in the frame can be changed there. Results of 32 bits are extended, so they need a register.
        if let (Loc::Spill(n), W::W64, Some(alu)) = (self.ra.loc(d), w, alu(op)) {
            if self.ra.loc(a) == Loc::Spill(n) {
                let m = self.local(self.spill_at(n));
                match b {
                    Opnd::I(n) => self.a.alu_mi(alu, 8, &m, n),
                    Opnd::V(b) => {
                        let b = self.int(b, R11);
                        self.a.alu_m(alu, 8, &m, b);
                    }
                }
                return;
            }
        }
        let r = self.target_reg(d, R11);
        match (op, b) {
            (IntOp::Shl | IntOp::Shr | IntOp::Sar, Opnd::I(n)) => self.shift_const(op, w, r, a, n),
            (IntOp::Shl | IntOp::Shr | IntOp::Sar, Opnd::V(n)) => self.shift_by(shift_op(op), w, None, r, a, n),
            (IntOp::Mul, Opnd::I(n)) => self.multiply(w, r, a, n),
            (_, Opnd::I(n)) => self.with_const(op, w, r, a, n),
            (_, Opnd::V(b)) => self.with_reg(op, w, r, a, b),
        }
        self.done(d, r);
    }

    fn with_const(&mut self, op: IntOp, w: W, r: Reg, a: V, n: i32) {
        if matches!(op, IntOp::Add | IntOp::Sub) {
            // Three operands. The smallest number has no opposite.
            let by = if op == IntOp::Add { Some(n) } else { n.checked_neg() };
            match (self.reg(a), by) {
                (Some(s), Some(by)) if s != r => {
                    return if by == 0 { self.a.mov(w, r, s) } else { self.a.lea(w, r, &M::at(s, by)) };
                }
                _ => self.load_int(r, a),
            }
            if n == 0 {
                return self.a.mov(w, r, r);
            }
            // The form whose constant takes one byte.
            let (alu, n) = match (op, n) {
                (IntOp::Add, 128) => (Alu::Sub, -128),
                (IntOp::Sub, 128) => (Alu::Add, -128),
                (IntOp::Add, n) => (Alu::Add, n),
                (_, n) => (Alu::Sub, n),
            };
            self.a.alu_i(alu, w, r, n);
            return self.flags_of(r, w, false);
        }
        if let (IntOp::And, 0xff | 0xffff) = (op, n) {
            let s = self.int_rm(a, r);
            return self.a.load(if n == 0xff { Kind::U8 } else { Kind::U16 }, r, &s);
        }
        // A mask without sign clears the upper half in any case.
        let w = if op == IntOp::And && n >= 0 { W::W32 } else { w };
        self.load_int(r, a);
        self.a.alu_i(alu(op).unwrap(), w, r, n);
        self.flags_of(r, w, true);
    }

    fn with_reg(&mut self, op: IntOp, w: W, r: Reg, a: V, b: V) {
        let (mut a, mut b) = (a, b);
        let commutes = op != IntOp::Sub;
        let folded = matches!(self.ra.loc(a), Loc::Fold(_));
        if commutes && (self.reg(b) == Some(r) || folded || self.reg(a).is_none() && self.reg(b).is_some()) {
            std::mem::swap(&mut a, &mut b);
        }
        if let (IntOp::Add, Some(x), Some(y)) = (op, self.reg(a), self.reg(b)) {
            if x != r {
                // rbp and r13 as base take a byte more.
                let (x, y) = if x & 7 == RBP { (y, x) } else { (x, y) };
                return self.a.lea(w, r, &M { index: y, ..M::at(x, 0) });
            }
        }
        if !commutes && self.reg(b) == Some(r) && self.reg(a) != Some(r) {
            // a - r
            self.a.unary(Un::Neg, w, &Rm::R(r));
            match self.imm(Opnd::V(a), w) {
                Some(n) => self.a.alu_i(Alu::Add, w, r, n),
                None => {
                    let a = self.int_rm(a, R10);
                    self.a.alu(Alu::Add, w, r, &a);
                }
            }
            return self.flags_of(r, w, false);
        }
        // The address of the operand may need registers, so it comes before the result.
        let b = self.int_rm(b, R10);
        self.load_int(r, a);
        match alu(op) {
            Some(op) => {
                self.a.alu(op, w, r, &b);
                self.flags_of(r, w, !matches!(op, Alu::Add | Alu::Sub));
            }
            None => self.a.imul(w, r, &b),
        }
    }

    fn multiply(&mut self, w: W, r: Reg, a: V, n: i32) {
        if let (Some(s), 3 | 5 | 9) = (self.reg(a), n) {
            let scale = (n - 1).trailing_zeros() as u8;
            return self.a.lea(w, r, &M { index: s, scale, ..M::at(s, 0) });
        }
        match n {
            0 => self.a.clear_reg(r),
            1 => {
                self.load_int(r, a);
                self.a.mov(w, r, r);
            }
            -1 => {
                self.load_int(r, a);
                self.a.unary(Un::Neg, w, &Rm::R(r));
            }
            n if n > 0 && n & (n - 1) == 0 => self.shift_const(IntOp::Shl, w, r, a, n.trailing_zeros() as i32),
            n => {
                let s = self.int_rm(a, r);
                self.a.imul_i(w, r, &s, n);
            }
        }
    }

    fn shift_const(&mut self, op: IntOp, w: W, r: Reg, a: V, n: i32) {
        let n = n & if w == W::W64 { 63 } else { 31 };
        match (op, n, self.reg(a)) {
            (IntOp::Shl, 1, Some(s)) if s != r => return self.a.lea(w, r, &M { index: s, ..M::at(s, 0) }),
            _ => self.load_int(r, a),
        }
        if n == 0 {
            return self.a.mov(w, r, r);
        }
        self.a.shift_i(shift_op(op), w, r, n);
        self.flags_of(r, w, false);
    }

    /// `r = a op n` with the count in a register. `ext`: how the result is extended.
    fn shift_by(&mut self, op: Sh, w: W, ext: Option<Kind>, r: Reg, a: V, n: V) {
        let there = self.reg(n) == Some(RCX);
        // Another value may live in rcx. If that is the result, nobody needs the old one.
        let keep = !there && r != RCX && self.ra.across(self.at) & int(RCX) != 0;
        if keep {
            self.a.mov(W::W64, R10, RCX);
        }
        // The shift happens in a register that holds neither the count nor another operand that is still needed.
        let t = if r == RCX || self.reg(n) == Some(r) { R11 } else { r };
        self.load_int(t, a);
        if !there {
            // The value of `n` may be the one that was just saved.
            self.load_int(RCX, n);
        }
        self.a.shift_cl(op, w, t);
        match ext {
            Some(k) => self.a.load(k, r, &Rm::R(t)),
            None => self.a.mov(W::W64, r, t),
        }
        if keep {
            self.a.mov(W::W64, RCX, R10);
        }
    }

    pub fn unary(&mut self, op: Un, w: W, d: V, a: V) {
        if let (Loc::Spill(n), W::W64) = (self.ra.loc(d), w) {
            if self.ra.loc(a) == Loc::Spill(n) {
                let m = self.local(self.spill_at(n));
                return self.a.unary(op, w, &Rm::M(m));
            }
        }
        let r = self.target_reg(d, R11);
        self.load_int(r, a);
        self.a.unary(op, w, &Rm::R(r));
        if op == Un::Neg {
            self.flags_of(r, w, false);
        }
        self.done(d, r);
    }

    /// The allocator keeps rax and rdx free for this.
    pub fn mul_high(&mut self, signed: bool, d: V, a: V, b: V) {
        let (a, b) = if self.reg(b) == Some(RAX) { (b, a) } else { (a, b) };
        // A folded operand needs registers for its address.
        let b = self.int_rm(b, R11);
        self.load_int(RAX, a);
        self.a.unary(if signed { Un::Imul } else { Un::Mul }, W::W64, &b);
        self.done(d, RDX);
    }

    // ----------------------------------------------- division, shift, index

    /// Most numbers are not negative and have at most 32 bits; that division is much faster and needs no correction.
    /// The others are divided out of line.
    pub fn div(&mut self, op: DivOp, k: IntKind, d: V, a: V, b: V, loc: u32) {
        let b = self.int_rm(b, R11);
        let zero = self.panic_label(Message::DivisionByZero, loc);
        let (slow, done) = (self.a.label(), self.a.label());
        self.load_int(RAX, a);
        let small = matches!(k, IntKind::U8 | IntKind::U16 | IntKind::U32);
        if small {
            self.a.clear_reg(RDX);
        } else {
            self.a.mov(W::W64, RDX, RAX);
            self.a.alu(Alu::Or, W::W64, RDX, &b);
            self.a.shift_i(Sh::Shr, W::W64, RDX, 32);
            self.a.jcc(C::Ne, slow);
        }
        self.test_zero(&b, 4);
        self.a.jcc(C::E, zero);
        // rdx is 0 here.
        self.a.unary(Un::Div, W::W32, &b);
        self.a.bind(done);
        self.done(d, if op == DivOp::Floor { RAX } else { RDX });
        if !small {
            self.stub(slow, done, Slow::Div { op, k, w: width(k), b, zero });
        }
    }

    /// Compares a register or memory of 4 or 8 bytes with 0.
    pub fn test_zero(&mut self, x: &Rm, size: u32) {
        match x {
            Rm::R(r) => self.a.test(if size == 8 { W::W64 } else { W::W32 }, *r, x),
            Rm::M(m) => self.a.alu_mi(Alu::Cmp, size, m, 0),
        }
    }

    pub fn shift(&mut self, left: bool, k: IntKind, d: V, a: V, n: V, loc: u32) {
        let (slow, done) = (self.a.label(), self.a.label());
        // Without sign, negative counts are big.
        match self.int_rm(n, R11) {
            Rm::R(n) => self.a.alu_i(Alu::Cmp, W::W64, n, k.bits() as i32),
            Rm::M(n) => self.a.alu_mi(Alu::Cmp, 8, &n, k.bits() as i32),
        }
        self.a.jcc(C::Ae, slow);
        let r = self.target_reg(d, R11);
        let (op, ext) = match (left, k.signed()) {
            (true, _) => (Sh::Shl, (k.bits() < 32 || k == IntKind::I32).then(|| kind_of(k))),
            (false, true) => (Sh::Sar, None),
            (false, false) => (Sh::Shr, None),
        };
        // Values are extended, so a shift to the right is right with all 64 bits.
        let w = if left { width(k) } else { W::W64 };
        self.shift_by(op, w, ext, r, a, n);
        self.a.bind(done);
        self.done(d, r);
        let negative = k.signed().then(|| self.panic_label(Message::NegativeShift, loc));
        self.stub(slow, done, Slow::Shift { to: r, a: (!left && k.signed()).then_some(a), n, negative });
    }

    pub fn index(&mut self, d: V, i: V, len: &Addr, loc: u32) {
        let (slow, done) = (self.a.label(), self.a.label());
        let r = self.target_reg(d, R11);
        if let Some(n) = self.constant(i).and_then(|n| i32::try_from(n).ok()) {
            let m = self.addr_with(len, R10);
            if n >= 0 {
                self.a.alu_mi(Alu::Cmp, 8, &m, n);
                self.a.jcc(C::Le, slow);
                self.a.mov_i(r, n as i64);
            } else {
                self.a.load(Kind::I64, r, &Rm::M(m));
                self.a.alu_i(Alu::Add, W::W64, r, n);
                self.a.jcc(C::S, slow);
            }
            self.done(d, r);
            return self.stub(slow, done, Slow::BadIndex { i: n, len: (n >= 0).then_some(m), sum: r, loc });
        }
        let m = self.addr_with(len, R10);
        let i = self.int(i, R11);
        self.a.alu(Alu::Cmp, W::W64, i, &Rm::M(m));
        self.a.jcc(C::Ae, slow);
        self.a.mov(W::W64, r, i);
        self.a.bind(done);
        self.done(d, r);
        self.stub(slow, done, Slow::Index { to: r, i, len: m, loc, view: None });
    }

    // --------------------------------------------------------------- floats

    /// Instructions that only write the low part of a register wait for its old value, which nobody needs.
    pub fn clear_unless(&mut self, x: Reg, same: &Rm) {
        if *same != Rm::R(x) {
            self.a.clear_f(x);
        }
    }

    pub fn float_bin(&mut self, op: FloatOp, w: F, d: V, a: V, b: V) {
        let (mut a, mut b) = (a, b);
        let x = self.target_reg(d, XMM15);
        if matches!(op, FloatOp::Add | FloatOp::Mul)
            && (self.reg(b) == Some(x) || self.reg(a).is_none() && self.reg(b).is_some())
        {
            std::mem::swap(&mut a, &mut b);
        }
        let mut b = self.float_rm(b, XMM14);
        if b == Rm::R(x) && self.reg(a) != Some(x) {
            self.a.mov_f(XMM14, x);
            b = Rm::R(XMM14);
        }
        self.load_float(x, a);
        let op = match op {
            FloatOp::Add => Sse::Add,
            FloatOp::Sub => Sse::Sub,
            FloatOp::Mul => Sse::Mul,
            FloatOp::Div => Sse::Div,
        };
        self.a.sse(op, w, x, &b);
        self.done_float(d, x);
    }

    pub fn float_fn(&mut self, op: FloatFn, w: F, d: V, a: V) {
        let x = self.target_reg(d, XMM15);
        let mode = match op {
            FloatFn::Neg | FloatFn::Abs => {
                self.load_float(x, a);
                let sign = if w == F::F32 { 1 << 31 } else { 1 << 63 };
                if op == FloatFn::Neg {
                    let m = self.a.mask(sign);
                    self.a.bits(Bits::Xor, x, &Rm::M(m));
                } else {
                    let m = self.a.mask(sign - 1);
                    self.a.bits(Bits::And, x, &Rm::M(m));
                }
                return self.done_float(d, x);
            }
            FloatFn::Sqrt => None,
            FloatFn::Round => Some(0),
            FloatFn::Floor => Some(1),
            FloatFn::Ceil => Some(2),
            FloatFn::Trunc => Some(3),
        };
        let s = self.float_rm(a, XMM15);
        self.clear_unless(x, &s);
        match mode {
            Some(m) => self.a.round(w, x, &s, m),
            None => self.a.sse(Sse::Sqrt, w, x, &s),
        }
        self.done_float(d, x);
    }

    pub fn int_to_float(&mut self, signed: bool, w: F, d: V, a: V) {
        let x = self.target_reg(d, XMM15);
        if signed {
            let s = self.int_rm(a, R11);
            self.a.clear_f(x);
            self.a.int_to_float(w, x, &s);
            return self.done_float(d, x);
        }
        let (slow, done) = (self.a.label(), self.a.label());
        let r = self.int(a, R11);
        self.a.clear_f(x);
        self.a.test(W::W64, r, &Rm::R(r));
        self.a.jcc(C::S, slow);
        self.a.int_to_float(w, x, &Rm::R(r));
        self.a.bind(done);
        self.done_float(d, x);
        self.stub(slow, done, Slow::BigToFloat { w, to: x, from: r });
    }

    pub fn float_to_int(&mut self, k: IntKind, w: F, d: V, a: V) {
        let (slow, done) = (self.a.label(), self.a.label());
        let x = self.float(a, XMM15);
        let r = self.target_reg(d, R11);
        // What does not fit in 64 bits becomes the smallest number.
        self.a.float_to_int(w, r, &Rm::R(x));
        let strange = match k {
            IntKind::I64 => {
                self.a.alu_i(Alu::Cmp, W::W64, r, 1);
                C::O
            }
            IntKind::U64 => {
                self.a.test(W::W64, r, &Rm::R(r));
                C::S
            }
            IntKind::U8 | IntKind::U16 => {
                self.a.alu_i(Alu::Cmp, W::W64, r, k.max() as i32);
                C::A
            }
            _ => {
                self.a.load(kind_of(k), R10, &Rm::R(r));
                self.a.alu(Alu::Cmp, W::W64, R10, &Rm::R(r));
                C::Ne
            }
        };
        self.a.jcc(strange, slow);
        self.a.bind(done);
        self.done(d, r);
        self.stub(slow, done, Slow::ToInt { k, w, to: r, from: x });
    }
}

pub fn alu(op: IntOp) -> Option<Alu> {
    match op {
        IntOp::Add => Some(Alu::Add),
        IntOp::Sub => Some(Alu::Sub),
        IntOp::And => Some(Alu::And),
        IntOp::Or => Some(Alu::Or),
        IntOp::Xor => Some(Alu::Xor),
        _ => None,
    }
}

fn shift_op(op: IntOp) -> Sh {
    match op {
        IntOp::Shl => Sh::Shl,
        IntOp::Shr => Sh::Shr,
        _ => Sh::Sar,
    }
}
