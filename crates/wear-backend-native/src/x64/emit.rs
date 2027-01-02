//! Single instructions: where the operands are, memory, counting references.

use super::cold::{Message, Slow};
use super::number::alu;
use super::*;
use crate::rt::Rt;

/// Number of the size class of a block, as in `wr_size_class`.
fn size_class(size: u32) -> i32 {
    let n = size.div_ceil(8) as i32;
    match n {
        0 => 0,
        1..=16 => n - 1,
        17..=32 => 16 + ((n - 17) >> 1),
        33..=64 => 24 + ((n - 33) >> 2),
        _ => 32 + ((n - 65) >> 3),
    }
}

impl Enc<'_> {
    // ------------------------------------------------------------- operands

    /// The value of a constant integer.
    pub fn constant(&self, v: V) -> Option<i64> {
        match self.ra.known(v) {
            Some(Const::Int(n)) => Some(n),
            _ => None,
        }
    }

    /// An operand that becomes a constant in the instruction, unless a register holds it anyway. Operations on 32 bits
    /// only look at the lower half.
    pub fn imm(&self, o: Opnd, w: W) -> Option<i32> {
        match o {
            Opnd::I(n) => Some(n),
            Opnd::V(v) if self.ra.loc(v) != Loc::Const => None,
            Opnd::V(v) => match (self.constant(v)?, w) {
                (n, W::W32) => Some(n as i32),
                (n, W::W64) => i32::try_from(n).ok(),
            },
        }
    }

    /// The register of `v`, if it has one.
    pub fn reg(&self, v: V) -> Option<Reg> {
        match self.ra.loc(v) {
            Loc::Reg(r) => Some(r),
            _ => None,
        }
    }

    /// The register in which a result is computed: its own one or `tmp`.
    pub fn target_reg(&self, d: V, tmp: Reg) -> Reg {
        self.reg(d).unwrap_or(tmp)
    }

    /// Puts an integer into a register. Leaves the flags alone.
    pub fn load_int(&mut self, r: Reg, v: V) {
        match self.ra.loc(v) {
            Loc::Reg(s) => self.a.mov(W::W64, r, s),
            Loc::Const => self.load_const(r, v),
            _ => {
                let m = self.in_memory(v, r);
                self.a.load(Kind::I64, r, &Rm::M(m));
            }
        }
    }

    fn load_const(&mut self, r: Reg, v: V) {
        match self.ra.known(v) {
            Some(Const::Int(n)) => self.a.mov_i(r, n),
            Some(Const::Addr(Addr { base: Base::Sym(s), disp, .. })) => self.a.mov_sym(r, s, disp),
            Some(Const::Addr(Addr { base: Base::Slot(s), disp, .. })) => {
                let m = self.local(self.slots[s.0 as usize] + disp);
                self.a.lea(W::W64, r, &m);
            }
            c => unreachable!("{v:?} is {c:?}"),
        }
    }

    /// The instruction that writes the register, when it became a part of the only one that reads it.
    pub fn folded(&self, v: V) -> Option<&'_ Inst> {
        let Loc::Fold(n) = self.ra.loc(v) else { return None };
        let (b, k) = self.ra.folds[n as usize];
        Some(&self.f.blocks[b as usize].insts[k as usize])
    }

    /// Memory that holds the register: its place in the frame, or what a folded load reads. That one may need `tmp` for
    /// its address.
    fn in_memory(&mut self, v: V, tmp: Reg) -> M {
        match (self.ra.loc(v), self.folded(v)) {
            (Loc::Spill(n), _) => self.local(self.spill_at(n)),
            (_, Some(&Inst::Load { a, .. })) => self.addr_with(&a, tmp),
            (l, i) => unreachable!("{v:?} is at {l:?}: {i:?}"),
        }
    }

    /// An integer in a register: its own one or `tmp`. Leaves the flags alone.
    pub fn int(&mut self, v: V, tmp: Reg) -> Reg {
        if let Loc::Reg(r) = self.ra.loc(v) {
            return r;
        }
        self.load_int(tmp, v);
        tmp
    }

    /// An integer in a register or in memory. A constant is put into `tmp`, which may also be needed for an address.
    pub fn int_rm(&mut self, v: V, tmp: Reg) -> Rm {
        match self.ra.loc(v) {
            Loc::Reg(r) => Rm::R(r),
            Loc::Const => {
                self.load_const(tmp, v);
                Rm::R(tmp)
            }
            _ => Rm::M(self.in_memory(v, tmp)),
        }
    }

    /// Stores a result that was computed in `r`, if that is not its place.
    pub fn done(&mut self, d: V, r: Reg) {
        match self.ra.loc(d) {
            Loc::Reg(d) => self.a.mov(W::W64, d, r),
            Loc::Spill(n) => {
                let m = self.local(self.spill_at(n));
                self.a.store(8, &m, r);
            }
            _ => {}
        }
    }

    /// Puts a float into a register. Leaves the flags alone.
    pub fn load_float(&mut self, x: Reg, v: V) {
        match self.float_rm(v, x) {
            Rm::R(s) => self.a.mov_f(x, s),
            Rm::M(m) => {
                let w = self.stored_width(v);
                self.a.load_f(w, x, &m);
            }
        }
    }

    /// How many bytes of a float in memory count.
    pub fn stored_width(&self, v: V) -> F {
        match (self.ra.loc(v), self.ra.known(v), self.folded(v)) {
            (Loc::Const, Some(Const::Float(_, w)), _) => w,
            (_, _, Some(Inst::Load { k: Kind::F32, .. })) => F::F32,
            // The frame has room for both, whatever it is.
            _ => F::F64,
        }
    }

    pub fn float(&mut self, v: V, tmp: Reg) -> Reg {
        if let Loc::Reg(r) = self.ra.loc(v) {
            return r;
        }
        self.load_float(tmp, v);
        tmp
    }

    /// A float in a register or in memory. Zero is put into `tmp`. An address may need r10.
    pub fn float_rm(&mut self, v: V, tmp: Reg) -> Rm {
        match self.ra.loc(v) {
            Loc::Reg(r) => Rm::R(r),
            Loc::Const => match self.ra.known(v) {
                Some(Const::Float(0, _)) => {
                    self.a.clear_f(tmp);
                    Rm::R(tmp)
                }
                Some(Const::Float(bits, w)) => Rm::M(self.a.float(w, bits)),
                c => unreachable!("{v:?} is {c:?}"),
            },
            _ => Rm::M(self.in_memory(v, R10)),
        }
    }

    pub fn done_float(&mut self, d: V, x: Reg) {
        match self.ra.loc(d) {
            Loc::Reg(d) => self.a.mov_f(d, x),
            Loc::Spill(n) => {
                let m = self.local(self.spill_at(n));
                self.a.store_f(F::F64, &m, x);
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ addresses

    /// A memory operand. Parts that have no register are loaded into r10 and r11.
    fn addr(&mut self, a: &Addr) -> M {
        self.addr_in(a, R10, R11)
    }

    /// The same with one temporary register only.
    pub fn addr_with(&mut self, a: &Addr, tmp: Reg) -> M {
        let other = if tmp == R11 { R10 } else { R11 };
        let m = self.addr_in(a, tmp, other);
        if !m.uses(other) {
            return m;
        }
        self.a.lea(W::W64, tmp, &m);
        M::at(tmp, 0)
    }

    fn addr_in(&mut self, a: &Addr, t1: Reg, t2: Reg) -> M {
        let mut m = match a.base {
            Base::None => M::at(NONE, a.disp),
            Base::Slot(s) => self.local(self.slots[s.0 as usize] + a.disp),
            Base::Sym(s) => M::sym(s, a.disp),
            Base::V(v) => match (self.ra.loc(v), self.ra.known(v)) {
                (Loc::Reg(r), _) => M::at(r, a.disp),
                (Loc::Const, Some(Const::Int(n))) if i32::try_from(n + a.disp as i64).is_ok() => {
                    M::at(NONE, (n + a.disp as i64) as i32)
                }
                (Loc::Const, Some(Const::Addr(Addr { base: Base::Sym(s), disp, .. }))) => M::sym(s, disp + a.disp),
                (Loc::Const, Some(Const::Addr(Addr { base: Base::Slot(s), disp, .. }))) => {
                    self.local(self.slots[s.0 as usize] + disp + a.disp)
                }
                _ => {
                    self.load_int(t1, v);
                    M::at(t1, a.disp)
                }
            },
        };
        let Some((i, scale)) = a.index else { return m };
        if let (Loc::Const, Some(n)) = (self.ra.loc(i), self.constant(i)) {
            let disp = n.checked_mul(scale as i64).and_then(|n| n.checked_add(m.disp as i64));
            if let Some(disp) = disp.and_then(|d| i32::try_from(d).ok()) {
                return M { disp, ..m };
            }
        }
        m.index = self.int(i, t2);
        m.scale = scale.trailing_zeros() as u8;
        if m.base == NONE && m.scale < 2 {
            // Shorter than an index without base.
            m.base = m.index;
            if m.scale == 0 {
                m.index = NONE;
            }
            m.scale = 0;
        }
        m
    }

    // --------------------------------------------------------- instructions

    pub fn inst(&mut self, i: &Inst) {
        let flags = self.flags.filter(|f| f.0 == self.a.here());
        self.write(i);
        if let Some((_, r, w, logic)) = flags.filter(|f| self.leaves_flags(i, f.1)) {
            self.flags = Some((self.a.here(), r, w, logic));
        }
    }

    /// The instruction changes neither the flags nor the register `r`.
    fn leaves_flags(&self, i: &Inst, r: Reg) -> bool {
        let other = |d: V| self.f.regs[d.0 as usize] == Class::Float || self.reg(d) != Some(r);
        match *i {
            Inst::Store { s: Opnd::V(v), .. } => self.folded(v).is_none(),
            Inst::Store { .. } => true,
            Inst::Load { d, .. } | Inst::Lea { d, .. } => other(d),
            Inst::Mov { d, s } => self.ra.loc(s) != Loc::Const && other(d),
            _ => false,
        }
    }

    fn write(&mut self, i: &Inst) {
        use Inst::*;
        match *i {
            Int { d, v } => {
                if let Some(r) = self.reg(d) {
                    if v == 0 {
                        self.a.clear_reg(r);
                    } else {
                        self.a.mov_i(r, v);
                    }
                } else if let Loc::Spill(n) = self.ra.loc(d) {
                    let m = self.local(self.spill_at(n));
                    if let Ok(v) = i32::try_from(v) {
                        self.a.store_i(8, &m, v);
                    } else {
                        self.a.mov_i(R11, v);
                        self.a.store(8, &m, R11);
                    }
                }
            }
            Float { d, v, w } => {
                let bits = if w == F::F32 { (v as f32).to_bits() as u64 } else { v.to_bits() };
                if self.ra.loc(d) == Loc::Const {
                    return;
                }
                let x = self.target_reg(d, XMM15);
                if bits == 0 {
                    self.a.clear_f(x);
                } else {
                    let m = self.a.float(w, bits);
                    self.a.load_f(w, x, &m);
                }
                self.done_float(d, x);
            }
            Mov { d, s } => self.copy(d, s),
            Lea { d, a } => self.address(d, &a),
            Load { d, k, a, .. } => {
                let m = self.addr(&a);
                match k {
                    Kind::F32 | Kind::F64 => {
                        let x = self.target_reg(d, XMM15);
                        self.a.load_f(if k == Kind::F32 { F::F32 } else { F::F64 }, x, &m);
                        self.done_float(d, x);
                    }
                    k => {
                        let r = self.target_reg(d, R11);
                        self.a.load(k, r, &Rm::M(m));
                        self.done(d, r);
                    }
                }
            }
            Store { k, a, s, .. } => self.store(k, &a, s),
            Bin { op, w, d, a, b } => self.bin(op, w, d, a, b),
            MulHigh { signed, d, a, b } => self.mul_high(signed, d, a, b),
            Neg { w, d, a } => self.unary(Un::Neg, w, d, a),
            Not { w, d, a } => self.unary(Un::Not, w, d, a),
            Ext { k, d, a } => {
                let r = self.target_reg(d, R11);
                let s = self.int_rm(a, R11);
                self.a.load(k, r, &s);
                self.done(d, r);
            }
            Set { d, c } => self.set(d, &c),
            Select { d, c, a, b } => self.select(d, &c, a, b),
            FloatBin { op, w, d, a, b } => self.float_bin(op, w, d, a, b),
            FloatFn { op, w, d, a } => self.float_fn(op, w, d, a),
            IntToFloat { signed, w, d, a } => self.int_to_float(signed, w, d, a),
            FloatToFloat { to, d, a } => {
                let from = if to == F::F64 { F::F32 } else { F::F64 };
                let x = self.target_reg(d, XMM15);
                let s = self.float_rm(a, XMM15);
                self.clear_unless(x, &s);
                self.a.float_to_float(from, x, &s);
                self.done_float(d, x);
            }
            FloatToInt { k, w, d, a } => self.float_to_int(k, w, d, a),
            Bits { d, a } => {
                let r = self.target_reg(d, R11);
                match self.float_rm(a, XMM15) {
                    Rm::R(x) => self.a.float_bits(r, x),
                    m => self.a.load(Kind::I64, r, &m),
                }
                self.done(d, r);
            }
            Div { op, k, d, a, b, loc } => self.div(op, k, d, a, b, loc),
            Shift { left, k, d, a, n, loc } => self.shift(left, k, d, a, n, loc),
            Inst::Index { d, i, len, loc } => self.index(d, i, &len, loc),
            Check { c, panic } => {
                let when = self.cmp(&c);
                let to = self.panic_label(Message::Given(panic.msg), panic.loc);
                self.jump_if(when, to);
            }
            Retain { p, null, fixed } => self.retain(p, null, fixed),
            Release { p, null, fixed, drop } => self.release(p, null, fixed, drop),
            Alloc { d, size } => self.alloc(d, size),
            Free { p, size } => self.free(p, size),
            Exit { c, to } => {
                let when = self.cmp(&c);
                let to = Label(self.target(to));
                self.jump_if(when, to);
            }
            Call(ref c) => self.call_inst(c),
        }
    }

    fn copy(&mut self, d: V, s: V) {
        let (to, from) = (self.ra.loc(d), self.ra.loc(s));
        if to == from {
            return;
        }
        if self.f.regs[d.0 as usize] == Class::Float {
            let x = self.target_reg(d, self.target_reg(s, XMM15));
            self.load_float(x, s);
            return self.done_float(d, x);
        }
        if let (Loc::Spill(n), Some(c)) = (to, self.imm(Opnd::V(s), W::W64)) {
            let m = self.local(self.spill_at(n));
            return self.a.store_i(8, &m, c);
        }
        let r = self.target_reg(d, self.target_reg(s, R11));
        if from == Loc::Const && self.constant(s) == Some(0) {
            self.a.clear_reg(r);
        } else {
            self.load_int(r, s);
        }
        self.done(d, r);
    }

    fn address(&mut self, d: V, a: &Addr) {
        if self.ra.loc(d) == Loc::Const {
            return;
        }
        let m = self.addr(a);
        let r = self.target_reg(d, R11);
        match m {
            M { base: NONE, index: NONE, .. } => match (m.fix, a.base) {
                (Fix::Sym(s), _) => self.a.mov_sym(r, s, m.disp),
                _ => self.a.mov_i(r, m.disp as i64),
            },
            m => self.a.lea(W::W64, r, &m),
        }
        self.done(d, r);
    }

    fn store(&mut self, k: Kind, a: &Addr, s: Opnd) {
        let size = k.size();
        if k.class() == Class::Float {
            let Opnd::V(v) = s else { unreachable!("a float is no constant operand") };
            let m = self.addr(a);
            if let (Loc::Const, Some(Const::Float(bits, _))) = (self.ra.loc(v), self.ra.known(v)) {
                // Some constants can be written as integers.
                let n = if size == 4 { Some(bits as i32) } else { i32::try_from(bits as i64).ok() };
                if let Some(n) = n {
                    return self.a.store_i(size, &m, n);
                }
            }
            let x = self.float_in(v, XMM15);
            return self.a.store_f(if size == 4 { F::F32 } else { F::F64 }, &m, x);
        }
        let w = if size == 8 { W::W64 } else { W::W32 };
        if let Some(n) = self.imm(s, w) {
            let m = self.addr(a);
            return self.a.store_i(size, &m, n);
        }
        let Opnd::V(v) = s else { unreachable!("constants are small") };
        if let Some(&Inst::Bin { op, a: x, b, .. }) = self.folded(v) {
            let first = matches!(self.folded(x), Some(Inst::Load { a: from, .. }) if from == a);
            return self.change(size, a, op, if first { b } else { Opnd::V(x) });
        }
        if let (Loc::Const, Some(Const::Addr(Addr { base: Base::Sym(s), disp, .. })), 8) =
            (self.ra.loc(v), self.ra.known(v), size)
        {
            let m = self.addr(a);
            return self.a.store_sym(&m, s, disp);
        }
        if let Some(r) = self.reg(v) {
            let m = self.addr(a);
            return self.a.store(size, &m, r);
        }
        let m = self.addr_with(a, R10);
        self.load_int(R11, v);
        self.a.store(size, &m, R11);
    }

    /// Load, operation and store at one address.
    fn change(&mut self, size: u32, a: &Addr, op: IntOp, x: Opnd) {
        let op = alu(op).expect("only simple operations become part of a store");
        let m = self.addr_with(a, R10);
        match (self.imm(x, if size == 8 { W::W64 } else { W::W32 }), x) {
            (Some(n), _) => self.a.alu_mi(op, size, &m, n),
            (None, Opnd::V(x)) => {
                let x = self.int(x, R11);
                self.a.alu_m(op, size, &m, x);
            }
            (None, Opnd::I(_)) => unreachable!("constants are small"),
        }
    }

    /// A float in a register while an address is in use: does not touch r10 and r11.
    fn float_in(&mut self, v: V, tmp: Reg) -> Reg {
        debug_assert!(!matches!(self.ra.loc(v), Loc::Fold(_)));
        self.float(v, tmp)
    }

    // ------------------------------------------------- references and memory

    fn retain(&mut self, p: V, null: bool, fixed: bool) {
        let done = self.a.label();
        let r = self.int(p, R10);
        if null {
            self.a.test(W::W64, r, &Rm::R(r));
            self.a.jcc(C::E, done);
        }
        if self.o.checked {
            if fixed {
                self.a.alu_mi(Alu::Cmp, 4, &M::at(r, 0), 0);
                self.a.jcc(C::S, done);
            }
            self.checked_call(Rt::wrk_checked_retain, r, None);
        } else if fixed {
            // Static objects have the top bit set, so they stay negative.
            self.a.load(Kind::U32, R11, &Rm::M(M::at(r, 0)));
            self.a.alu_i(Alu::Add, W::W32, R11, 1);
            self.a.jcc(C::S, done);
            self.a.store(4, &M::at(r, 0), R11);
        } else {
            self.a.alu_mi(Alu::Add, 4, &M::at(r, 0), 1);
        }
        self.a.bind(done);
    }

    fn release(&mut self, p: V, null: bool, fixed: bool, drop: Drop) {
        let (slow, done) = (self.a.label(), self.a.label());
        let r = self.int(p, R10);
        if null {
            self.a.test(W::W64, r, &Rm::R(r));
            self.a.jcc(C::E, done);
        }
        if self.o.checked {
            if fixed {
                self.a.alu_mi(Alu::Cmp, 4, &M::at(r, 0), 0);
                self.a.jcc(C::S, done);
            }
            self.checked_release(r, drop);
            self.a.bind(done);
            return;
        }
        if fixed {
            self.a.load(Kind::U32, R11, &Rm::M(M::at(r, 0)));
            self.a.alu_i(Alu::Sub, W::W32, R11, 1);
            // Less than 1 with the sign: a static object.
            self.a.jcc(C::L, done);
            self.a.store(4, &M::at(r, 0), R11);
        } else {
            self.a.alu_mi(Alu::Sub, 4, &M::at(r, 0), 1);
        }
        self.a.jcc(C::E, slow);
        self.a.bind(done);
        self.stub(slow, done, Slow::Drop { object: r, drop });
    }

    fn alloc(&mut self, d: V, size: u32) {
        if self.o.checked {
            return self.checked_alloc(d, size);
        }
        let class = size_class(size);
        let list = M::sym(Rt::wr_free_lists.sym(), 8 * class);
        let (slow, done) = (self.a.label(), self.a.label());
        let r = self.target_reg(d, R10);
        self.a.load(Kind::I64, r, &Rm::M(list));
        self.a.test(W::W64, r, &Rm::R(r));
        self.a.jcc(C::E, slow);
        self.a.load(Kind::I64, R11, &Rm::M(M::at(r, 0)));
        self.a.store(8, &list, R11);
        self.a.bind(done);
        self.done(d, r);
        self.stub(slow, done, Slow::Refill { to: r, class });
    }

    fn free(&mut self, p: V, size: u32) {
        let r = self.int(p, R10);
        if self.o.checked {
            return self.checked_call(Rt::wrk_checked_free, r, Some(size));
        }
        let list = M::sym(Rt::wr_free_lists.sym(), 8 * size_class(size));
        self.a.load(Kind::I64, R11, &Rm::M(list));
        self.a.store(8, &M::at(r, 0), R11);
        self.a.store(8, &list, r);
    }
}

#[cfg(test)]
mod tests {
    use super::size_class;

    #[test]
    fn size_classes() {
        // The same numbers as `wr_class_size` of the runtime: steps of 8, 16, 32, 64.
        let mut sizes = vec![];
        sizes.extend((8..=128).step_by(8));
        sizes.extend((144..=256).step_by(16));
        sizes.extend((288..=512).step_by(32));
        sizes.extend((576..=1024).step_by(64));
        assert_eq!(sizes.len(), 40);
        for size in 1..=1024 {
            let class = size_class(size) as usize;
            assert!(sizes[class] >= size && (class == 0 || sizes[class - 1] < size), "{size}");
        }
    }
}
