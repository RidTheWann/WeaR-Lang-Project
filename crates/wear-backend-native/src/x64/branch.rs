//! Comparisons, and what depends on them.

use super::*;

/// When a comparison is true, in terms of the flags.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum When {
    If(C),
    /// Floats: equal, and none is NaN. That takes two tests.
    Equal,
    Different,
}

impl When {
    fn negate(self) -> When {
        match self {
            When::If(c) => When::If(c.negate()),
            When::Equal => When::Different,
            When::Different => When::Equal,
        }
    }
}

fn condition(cc: Cc) -> C {
    match cc {
        Cc::Eq => C::E,
        Cc::Ne => C::Ne,
        Cc::Lt => C::L,
        Cc::Le => C::Le,
        Cc::Gt => C::G,
        Cc::Ge => C::Ge,
        Cc::B => C::B,
        Cc::Be => C::Be,
        Cc::A => C::A,
        Cc::Ae => C::Ae,
    }
}

/// The same order for values that are never negative and shorter than a register.
fn without_sign(cc: Cc) -> Cc {
    match cc {
        Cc::Lt => Cc::B,
        Cc::Le => Cc::Be,
        Cc::Gt => Cc::A,
        Cc::Ge => Cc::Ae,
        cc => cc,
    }
}

impl Enc<'_> {
    /// Writes a comparison. Only jumps, `setcc`, `cmov` and copies may follow before the result is used.
    pub fn cmp(&mut self, c: &Cmp) -> When {
        match *c {
            Cmp::Int { cc, w, a, b } => self.cmp_int(cc, w, a, b),
            Cmp::Mem { cc, k, ref a, b, .. } => self.cmp_mem(cc, k, a, b),
            Cmp::Test { zero, w, a, b } => {
                self.test(w, a, b);
                When::If(if zero { C::E } else { C::Ne })
            }
            Cmp::Float { cc, w, a, b } => self.cmp_float(cc, w, a, b),
        }
    }

    fn cmp_int(&mut self, cc: Cc, w: W, a: V, b: Opnd) -> When {
        if let (Some(n), Opnd::V(v), None) = (self.imm(Opnd::V(a), w), b, self.imm(b, w)) {
            return self.cmp_const(cc.swap(), w, v, n);
        }
        if let Some(n) = self.imm(b, w) {
            return self.cmp_const(cc, w, a, n);
        }
        let Opnd::V(b) = b else { unreachable!("constants are small") };
        if self.reg(a).is_none() && (self.reg(b).is_some() || matches!(self.ra.loc(a), Loc::Fold(_))) {
            // The address of a folded load may need r11 for a moment, so it comes first.
            let a = self.int_rm(a, R10);
            let b = self.int(b, R11);
            match a {
                Rm::R(a) => self.a.alu(Alu::Cmp, w, a, &Rm::R(b)),
                Rm::M(a) => self.a.alu_m(Alu::Cmp, if w == W::W64 { 8 } else { 4 }, &a, b),
            }
        } else {
            let b = self.int_rm(b, R10);
            let a = self.int(a, R11);
            self.a.alu(Alu::Cmp, w, a, &b);
        }
        When::If(condition(cc))
    }

    fn cmp_const(&mut self, cc: Cc, w: W, a: V, n: i32) -> When {
        let when = When::If(condition(cc));
        if let Some(&Inst::Bin { w: first, a, b, .. }) = self.folded(a) {
            self.test(if first == W::W64 { w } else { first }, a, b);
            return when;
        }
        let r = match self.int_rm(a, R10) {
            Rm::R(r) => r,
            Rm::M(m) => {
                self.a.alu_mi(Alu::Cmp, if w == W::W64 { 8 } else { 4 }, &m, n);
                return when;
            }
        };
        if n != 0 {
            self.a.alu_i(Alu::Cmp, w, r, n);
            return when;
        }
        if let Some((pos, x, width, logic)) = self.flags {
            if pos == self.a.here() && x == r {
                // The instruction before has tested it already. Only logic operations clear the carry and the overflow.
                let equality = matches!(cc, Cc::Eq | Cc::Ne);
                let same = width == w || width == W::W32 && equality;
                match cc {
                    _ if !same => {}
                    _ if logic || equality => return when,
                    Cc::Lt => return When::If(C::S),
                    Cc::Ge => return When::If(C::Ns),
                    _ => {}
                }
            }
        }
        self.a.test(w, r, &Rm::R(r));
        when
    }

    fn cmp_mem(&mut self, cc: Cc, k: Kind, a: &Addr, b: Opnd) -> When {
        let cc = if matches!(k, Kind::U8 | Kind::U32) { without_sign(cc) } else { cc };
        let when = When::If(condition(cc));
        let size = k.size();
        let m = self.addr_with(a, R10);
        match (self.imm(b, if size == 8 { W::W64 } else { W::W32 }), b) {
            (Some(n), _) => self.a.alu_mi(Alu::Cmp, size, &m, n),
            (None, Opnd::V(b)) => {
                let b = self.int(b, R11);
                self.a.alu_m(Alu::Cmp, size, &m, b);
            }
            (None, Opnd::I(_)) => unreachable!("constants are small"),
        }
        when
    }

    /// The flag `E` says whether `a & b` is 0.
    fn test(&mut self, w: W, a: V, b: Opnd) {
        let (a, b) = if self.imm(Opnd::V(a), w).is_some() {
            match b {
                Opnd::V(b) => (b, Opnd::V(a)),
                b => (a, b),
            }
        } else {
            (a, b)
        };
        if let Some(n) = self.imm(b, w) {
            let a = self.int_rm(a, R10);
            let size = match w {
                _ if (0..256).contains(&n) => 1,
                W::W64 if n < 0 => 8,
                _ => 4,
            };
            return self.a.test_i(size, &a, n);
        }
        let Opnd::V(b) = b else { unreachable!("constants are small") };
        // A folded load is the second one: its address may need r11 for a moment.
        let (a, b) = if self.reg(a).is_some() || matches!(self.ra.loc(b), Loc::Fold(_)) { (a, b) } else { (b, a) };
        let b = self.int_rm(b, R10);
        let a = self.int(a, R11);
        self.a.test(w, a, &b);
    }

    fn cmp_float(&mut self, cc: Fcc, w: F, a: V, b: V) -> When {
        // "Above" is false for NaN, "below" is true. So the bigger one comes first.
        let (x, y, when) = match cc {
            Fcc::Eq => (a, b, When::Equal),
            Fcc::Ne => (a, b, When::Different),
            Fcc::Lt => (b, a, When::If(C::A)),
            Fcc::Le => (b, a, When::If(C::Ae)),
            Fcc::Gt => (a, b, When::If(C::A)),
            Fcc::Ge => (a, b, When::If(C::Ae)),
            Fcc::Nlt => (b, a, When::If(C::Be)),
            Fcc::Nle => (b, a, When::If(C::B)),
            Fcc::Ngt => (a, b, When::If(C::Be)),
            Fcc::Nge => (a, b, When::If(C::B)),
        };
        let either = matches!(cc, Fcc::Eq | Fcc::Ne);
        let (x, y) = if either && self.reg(x).is_none() && self.reg(y).is_some() { (y, x) } else { (x, y) };
        let x = self.float(x, XMM15);
        let y = self.float_rm(y, XMM14);
        self.a.ucomis(w, x, &y);
        when
    }

    // ---------------------------------------------------------------- jumps

    pub fn jump_if(&mut self, when: When, to: Label) {
        match when {
            When::If(c) => self.a.jcc(c, to),
            When::Different => {
                self.a.jcc(C::Ne, to);
                self.a.jcc(C::P, to);
            }
            When::Equal => {
                let skip = self.a.label();
                self.a.jcc(C::P, skip);
                self.a.jcc(C::E, to);
                self.a.bind(skip);
            }
        }
    }

    pub fn jump_unless(&mut self, when: When, to: Label) {
        self.jump_if(when.negate(), to);
    }

    // ------------------------------------------------- values of conditions

    fn compares(&self, c: &Cmp, r: Reg) -> bool {
        let mut found = false;
        c.uses(&mut |v| found |= self.reads(v, r));
        found
    }

    /// The value of `v` needs the register `r`.
    fn reads(&self, v: V, r: Reg) -> bool {
        let mut found = self.f.regs[v.0 as usize] == Class::Int && self.reg(v) == Some(r);
        if let Some(i) = self.folded(v) {
            i.uses(&mut |v| found |= self.reads(v, r));
        }
        found
    }

    pub fn set(&mut self, d: V, c: &Cmp) {
        let r = self.target_reg(d, R11);
        let tested = self.flags.is_some_and(|(pos, ..)| pos == self.a.here());
        // Clearing the register first is better than extending the result, but it changes the flags.
        let clear = r != R11 && !tested && !self.compares(c, r);
        if clear {
            self.a.clear_reg(r);
        }
        let extended = match self.cmp(c) {
            When::If(c) => {
                self.a.setcc(c, r);
                clear
            }
            When::Equal => {
                self.a.setcc(C::E, r);
                self.a.setcc(C::Np, R10);
                self.a.alu(Alu::And, W::W32, r, &Rm::R(R10));
                clear
            }
            When::Different => {
                self.a.setcc(C::Ne, r);
                self.a.setcc(C::P, R10);
                self.a.alu(Alu::Or, W::W32, r, &Rm::R(R10));
                // The upper part of r10 was anything.
                false
            }
        };
        if !extended {
            self.a.load(Kind::U8, r, &Rm::R(r));
        }
        self.done(d, r);
    }

    pub fn select(&mut self, d: V, c: &Cmp, a: V, b: V) {
        if self.f.regs[d.0 as usize] == Class::Float {
            return self.select_float(d, c, a, b);
        }
        let when = self.cmp(c);
        let r = self.target_reg(d, R11);
        match when {
            When::If(c) => {
                // The result starts as one of the two; `cmov` may overwrite it with the other one.
                let (c, a, b) = if self.reg(a) == Some(r) { (c.negate(), b, a) } else { (c, a, b) };
                self.load_int(r, b);
                let a = self.int_rm(a, R10);
                self.a.cmov(c, r, &a);
            }
            w => {
                let (a, b) = if w == When::Equal { (a, b) } else { (b, a) };
                let mut b = self.int_rm(b, R10);
                if b == Rm::R(r) {
                    self.a.mov(W::W64, R10, r);
                    b = Rm::R(R10);
                }
                self.load_int(r, a);
                self.a.cmov(C::Ne, r, &b);
                self.a.cmov(C::P, r, &b);
            }
        }
        self.done(d, r);
    }

    fn select_float(&mut self, d: V, c: &Cmp, a: V, b: V) {
        let x = self.target_reg(d, XMM15);
        if let Some((op, w, first, second)) = smaller_or_bigger(c, a, b) {
            let mut s = self.float_rm(second, XMM14);
            if s == Rm::R(x) && self.reg(first) != Some(x) {
                self.a.mov_f(XMM14, x);
                s = Rm::R(XMM14);
            }
            self.load_float(x, first);
            self.a.sse(op, w, x, &s);
            return self.done_float(d, x);
        }
        let when = self.cmp(c);
        let (when, a, b) = if self.reg(b) == Some(x) { (when.negate(), b, a) } else { (when, a, b) };
        let skip = self.a.label();
        self.load_float(x, a);
        self.jump_if(when, skip);
        self.load_float(x, b);
        self.a.bind(skip);
        self.done_float(d, x);
    }
}

/// `x < y ? x : y` is what `minsd x, y` computes, also for NaN and zeros. The same for the other order.
fn smaller_or_bigger(c: &Cmp, a: V, b: V) -> Option<(Sse, F, V, V)> {
    let Cmp::Float { cc, w, a: x, b: y } = *c else { return None };
    let (less, a, b) = match cc {
        Fcc::Lt => (true, a, b),
        Fcc::Gt => (false, a, b),
        Fcc::Nlt => (true, b, a),
        Fcc::Ngt => (false, b, a),
        _ => return None,
    };
    match (less, (a, b) == (x, y), (a, b) == (y, x)) {
        (true, true, _) => Some((Sse::Min, w, x, y)),
        (true, _, true) => Some((Sse::Max, w, y, x)),
        (false, true, _) => Some((Sse::Max, w, x, y)),
        (false, _, true) => Some((Sse::Min, w, y, x)),
        _ => None,
    }
}
