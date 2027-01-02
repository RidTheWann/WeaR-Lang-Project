//! Rare paths, written behind the blocks. They keep all registers that are needed afterwards.

use super::*;
use crate::ra::CALLER_SAVED;
use crate::rt::Rt;

/// What a panic says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Message {
    Given(Sym),
    DivisionByZero,
    NegativeShift,
}

pub struct Stub {
    enter: Label,
    /// Where the usual path goes on.
    back: Label,
    /// Number of the instruction.
    at: u32,
    slow: Slow,
}

pub enum Slow {
    /// The last reference to an object went away.
    Drop { object: Reg, drop: Drop },
    /// The free list of a size class is empty.
    Refill { to: Reg, class: i32 },
    /// Dividend in rax. Negative numbers, big ones, and 0 as divisor.
    Div { op: DivOp, k: IntKind, w: W, b: Rm, zero: Label },
    /// Count outside of the width. `a` is given when its sign is the result.
    Shift { to: Reg, a: Option<V>, n: V, negative: Option<Label> },
    /// Counted from the end, or wrong. With a view, what follows is part of the rare path.
    Index { to: Reg, i: Reg, len: M, loc: u32, view: Option<usize> },
    /// A wrong constant. The length is in memory, or it is `sum` minus the index.
    BadIndex { i: i32, len: Option<M>, sum: Reg, loc: u32 },
    /// From a number with the top bit set.
    BigToFloat { w: F, to: Reg, from: Reg },
    /// Outside of the range of the kind, or NaN.
    ToInt { k: IntKind, w: F, to: Reg, from: Reg },
}

impl Enc<'_> {
    pub fn stub(&mut self, enter: Label, back: Label, slow: Slow) {
        self.stubs.push(Stub { enter, back, at: self.at, slow });
    }

    /// Code that ends the program with this message. Equal ones are written once.
    pub fn panic_label(&mut self, m: Message, loc: u32) -> Label {
        let same = self.panics.iter().rev().take(8).find(|p| p.0 == m && p.1 == loc);
        if let Some(p) = same {
            return p.2;
        }
        let l = self.a.label();
        self.panics.push((m, loc, l));
        l
    }

    /// Everything behind the blocks.
    pub fn rare_paths(&mut self) {
        // Writing them can make new ones.
        let mut i = 0;
        while i < self.stubs.len() {
            let Stub { enter, back, at, .. } = self.stubs[i];
            self.a.bind(enter);
            self.at = at;
            let slow = std::mem::replace(&mut self.stubs[i].slow, Slow::Refill { to: 0, class: 0 });
            self.slow(slow, back);
            i += 1;
        }
        for i in 0..self.panics.len() {
            let (m, loc, l) = self.panics[i];
            self.a.bind(l);
            match m {
                Message::Given(s) => self.a.mov_sym(RDI, s, 0),
                Message::DivisionByZero => self.text("integer division by zero"),
                Message::NegativeShift => self.text("negative shift count"),
            }
            self.a.mov_i(RSI, loc as i64);
            self.call_and_end(Rt::wr_panic);
        }
    }

    fn text(&mut self, s: &str) {
        let m = self.a.text(s);
        self.a.lea(W::W64, RDI, &m);
    }

    /// Calls a function that does not return.
    fn call_and_end(&mut self, f: Rt) {
        if self.depth() % 16 != 0 {
            self.a.push(RAX);
        }
        self.a.call_sym(f.sym());
    }

    fn slow(&mut self, slow: Slow, back: Label) {
        match slow {
            Slow::Drop { object, drop } => {
                let kept = self.keep(self.ra.across(self.at) & CALLER_SAVED, 0);
                self.a.mov(W::W64, RDI, object);
                self.drop_rdi(drop);
                self.give_back(kept);
            }
            Slow::Refill { to, class } => {
                let set = self.ra.across(self.at) & CALLER_SAVED & !crate::ra::int(to);
                let kept = self.keep(set, 0);
                self.a.mov_i(RDI, class as i64);
                self.a.call_sym(Rt::wr_alloc_refill.sym());
                self.a.mov(W::W64, to, RAX);
                self.give_back(kept);
            }
            Slow::Div { op, k, w, b, zero } => self.slow_div(op, k, w, b, zero),
            Slow::Shift { to, a, n, negative } => {
                if let Some(negative) = negative {
                    let n = self.int_rm(n, R11);
                    self.test_zero(&n, 8);
                    self.a.jcc(C::S, negative);
                }
                match a {
                    Some(a) => {
                        self.load_int(to, a);
                        self.a.shift_i(Sh::Sar, W::W64, to, 63);
                    }
                    None => self.a.clear_reg(to),
                }
            }
            Slow::Index { to, i, len, loc, view } => {
                let bad = self.a.label();
                self.a.load(Kind::I64, R10, &Rm::M(len));
                if i == R11 {
                    self.a.alu(Alu::Add, W::W64, R11, &Rm::R(R10));
                } else {
                    self.a.lea(W::W64, R11, &M { index: R10, ..M::at(i, 0) });
                }
                self.a.alu(Alu::Cmp, W::W64, R11, &Rm::R(R10));
                self.a.jcc(C::Ae, bad);
                self.a.mov(W::W64, to, R11);
                if view.is_none_or(|n| self.copy_view(n)) {
                    self.a.jmp(back);
                }
                self.a.bind(bad);
                if i == R11 {
                    self.a.alu(Alu::Sub, W::W64, R11, &Rm::R(R10));
                }
                self.a.mov(W::W64, RDI, i);
                self.a.mov(W::W64, RSI, R10);
                self.a.mov_i(RDX, loc as i64);
                return self.call_and_end(Rt::wr_panic_index);
            }
            Slow::BadIndex { i, len, sum, loc } => {
                match len {
                    Some(m) => self.a.load(Kind::I64, RSI, &Rm::M(m)),
                    None => {
                        self.a.mov(W::W64, RSI, sum);
                        self.a.alu_i(Alu::Sub, W::W64, RSI, i);
                    }
                }
                self.a.mov_i(RDI, i as i64);
                self.a.mov_i(RDX, loc as i64);
                return self.call_and_end(Rt::wr_panic_index);
            }
            Slow::BigToFloat { w, to, from } => {
                // Half of it, rounded to an odd number, so that the last bit still counts when the float is rounded.
                self.a.mov(W::W32, R10, from);
                self.a.alu_i(Alu::And, W::W32, R10, 1);
                self.a.mov(W::W64, R11, from);
                self.a.shift_i(Sh::Shr, W::W64, R11, 1);
                self.a.alu(Alu::Or, W::W64, R11, &Rm::R(R10));
                self.a.int_to_float(w, to, &Rm::R(R11));
                self.a.sse(Sse::Add, w, to, &Rm::R(to));
            }
            Slow::ToInt { k, w, to, from } => self.slow_to_int(k, w, to, from, back),
        }
        self.a.jmp(back);
    }

    /// Quotient in rax, remainder in rdx.
    fn slow_div(&mut self, op: DivOp, k: IntKind, w: W, b: Rm, zero: Label) {
        let size = if w == W::W64 { 8 } else { 4 };
        self.test_zero(&b, size);
        self.a.jcc(C::E, zero);
        if !k.signed() {
            self.a.clear_reg(RDX);
            return self.a.unary(Un::Div, w, &b);
        }
        let (one, done) = (self.a.label(), self.a.label());
        match &b {
            Rm::R(r) => self.a.alu_i(Alu::Cmp, w, *r, -1),
            Rm::M(m) => self.a.alu_mi(Alu::Cmp, size, m, -1),
        }
        self.a.jcc(C::E, one);
        self.a.sign_to_rdx(w);
        self.a.unary(Un::Idiv, w, &b);
        // The processor rounds to zero. That is wrong when there is a remainder whose sign is not that of the divisor.
        self.a.test(w, RDX, &Rm::R(RDX));
        self.a.jcc(C::E, done);
        let sign = if op == DivOp::Floor { RDX } else { RAX };
        self.a.mov(w, sign, RDX);
        self.a.alu(Alu::Xor, w, sign, &b);
        self.a.jcc(C::Ns, done);
        if op == DivOp::Floor {
            self.a.alu_i(Alu::Sub, w, RAX, 1);
        } else {
            self.a.alu(Alu::Add, w, RDX, &b);
        }
        self.a.jmp(done);
        // The smallest number divided by -1 does not fit, and the instruction would fail.
        self.a.bind(one);
        if op == DivOp::Floor {
            self.a.unary(Un::Neg, w, &Rm::R(RAX));
        } else {
            self.a.clear_reg(RDX);
        }
        self.a.bind(done);
        if k != IntKind::I64 {
            let r = if op == DivOp::Floor { RAX } else { RDX };
            self.a.load(super::number::kind_of(k), r, &Rm::R(r));
        }
    }

    fn slow_to_int(&mut self, k: IntKind, w: F, to: Reg, from: Reg, back: Label) {
        let (zero, big) = (self.a.label(), self.a.label());
        self.a.clear_f(XMM14);
        self.a.ucomis(w, from, &Rm::R(XMM14));
        if k == IntKind::U64 {
            // Zero, negative or NaN.
            self.a.jcc(C::Be, zero);
            let half = if w == F::F32 { (2f32.powi(63)).to_bits() as u64 } else { 2f64.powi(63).to_bits() };
            let m = self.a.float(w, half);
            self.a.mov_f(XMM14, from);
            self.a.sse(Sse::Sub, w, XMM14, &Rm::M(m));
            self.a.float_to_int(w, to, &Rm::R(XMM14));
            self.a.test(W::W64, to, &Rm::R(to));
            self.a.jcc(C::S, big);
            self.a.mov_i(R10, i64::MIN);
            self.a.alu(Alu::Xor, W::W64, to, &Rm::R(R10));
            self.a.jmp(back);
            self.a.bind(big);
            self.a.mov_i(to, -1);
            self.a.jmp(back);
        } else {
            self.a.jcc(C::P, zero);
            // Copies of constants do not change the flags.
            self.a.mov_i(to, k.max() as i64);
            self.a.jcc(C::A, back);
            self.a.mov_i(to, k.min() as i64);
            self.a.jmp(back);
        }
        self.a.bind(zero);
        self.a.clear_reg(to);
    }
}
