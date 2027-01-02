//! Calls: arguments, results, and registers that must survive.
//!
//! On the usual way through a function `rsp` stays where it is: arguments and saved registers have places in the
//! frame. Everywhere else a call pushes what it must save, so that rare code costs nothing where it is not reached.

use super::frame::bits;
use super::*;
use crate::ra::{int, Set, CALLER_SAVED, FLOAT_ARGS, INT_ARGS, INT_RETS};
use crate::rt::Rt;

/// Where the value for an integer register comes from. Places in the frame are given by their distance from the
/// normal `rsp`.
#[derive(Clone, Copy, Debug)]
pub enum From {
    Reg(Reg),
    Stack(i32),
    Int(i64),
    Sym(Sym, i32),
    /// Address of a place in the frame.
    Frame(i32),
    /// An address that depends on registers.
    Sum(Sum),
    /// What lies at an address.
    Load(Sum, Kind),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sum {
    base: Part,
    index: Part,
    scale: u8,
    disp: i32,
    sym: Option<Sym>,
}

/// A register, or something that must be put into one first, as in [`From`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    None,
    Reg(Reg),
    Stack(i32),
    Int(i64),
    Sym(Sym, i32),
    Frame(i32),
}

impl From {
    fn reads(&self, r: Reg) -> bool {
        match self {
            From::Reg(s) => *s == r,
            From::Sum(s) | From::Load(s, _) => s.base == Part::Reg(r) || s.index == Part::Reg(r),
            _ => false,
        }
    }
}

/// The same for a float register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FloatFrom {
    Reg(Reg),
    Stack(i32),
    Load(Sum, F),
    Constant(V),
}

/// Copies to registers that happen at the same time.
#[derive(Default)]
pub struct Copies {
    ints: Vec<(Reg, From)>,
    floats: Vec<(Reg, FloatFrom)>,
}

/// What was pushed for a call.
pub struct Kept {
    ints: u32,
    floats: u32,
    /// Bytes for the arguments on the stack.
    stack: i32,
    /// Bytes for arguments, floats, and to have a multiple of 16.
    extra: i32,
}

impl Enc<'_> {
    // -------------------------------------------------------------- sources

    fn int_source(&self, v: V) -> From {
        if let Some(Inst::Load { a, k, .. }) = self.folded(v) {
            return From::Load(self.sum(a), *k);
        }
        match (self.ra.loc(v), self.ra.known(v)) {
            (Loc::Reg(r), _) => From::Reg(r),
            (Loc::Spill(n), _) => From::Stack(self.spill_at(n)),
            (_, Some(Const::Int(n))) => From::Int(n),
            (_, Some(Const::Addr(a))) => self.address_source(&a),
            (l, k) => unreachable!("{v:?} is at {l:?}, {k:?}"),
        }
    }

    fn float_source(&self, v: V) -> FloatFrom {
        if let Some(Inst::Load { a, .. }) = self.folded(v) {
            return FloatFrom::Load(self.sum(a), self.stored_width(v));
        }
        match self.ra.loc(v) {
            Loc::Reg(r) => FloatFrom::Reg(r),
            Loc::Spill(n) => FloatFrom::Stack(self.spill_at(n)),
            _ => FloatFrom::Constant(v),
        }
    }

    fn part(&self, v: V) -> Part {
        match self.int_source(v) {
            From::Reg(r) => Part::Reg(r),
            From::Stack(at) => Part::Stack(at),
            From::Int(n) => Part::Int(n),
            From::Sym(s, disp) => Part::Sym(s, disp),
            From::Frame(at) => Part::Frame(at),
            other => unreachable!("{other:?} is no value of a register"),
        }
    }

    /// The address as a value.
    fn address_source(&self, a: &Addr) -> From {
        match self.sum(a) {
            Sum { base: Part::None, index: Part::None, sym: Some(s), disp, .. } => From::Sym(s, disp),
            Sum { base: Part::None, index: Part::None, sym: None, disp, .. } => From::Int(disp as i64),
            Sum { base: Part::Reg(RSP), index: Part::None, disp, .. } => From::Frame(disp),
            s => From::Sum(s),
        }
    }

    fn sum(&self, a: &Addr) -> Sum {
        let mut base = match a.base {
            Base::None => Part::None,
            Base::Slot(s) => Part::Frame(self.slots[s.0 as usize]),
            Base::Sym(s) => Part::Sym(s, 0),
            Base::V(v) => self.part(v),
        };
        let (mut index, mut scale) = match a.index {
            None => (Part::None, 0),
            Some((v, scale)) => (self.part(v), scale.trailing_zeros() as u8),
        };
        if scale == 0 && base == Part::None {
            std::mem::swap(&mut base, &mut index);
        }
        // Constants move into the displacement.
        let (mut disp, mut sym) = (a.disp as i64, None);
        let sum = |n: i64, scale: u8, disp: i64| {
            let n = n.checked_mul(1 << scale)?.checked_add(disp)?;
            i32::try_from(n).is_ok().then_some(n)
        };
        match base {
            Part::Int(n) => {
                if let Some(n) = sum(n, 0, disp) {
                    (base, disp) = (Part::None, n);
                }
            }
            Part::Sym(s, n) => (base, disp, sym) = (Part::None, disp + n as i64, Some(s)),
            Part::Frame(at) => (base, disp) = (Part::Reg(RSP), disp + at as i64),
            _ => {}
        }
        if let Part::Int(n) = index {
            if let Some(n) = sum(n, scale, disp) {
                (index, scale, disp) = (Part::None, 0, n);
            }
        }
        Sum { base, index, scale, disp: disp as i32, sym }
    }

    // --------------------------------------------------------------- copies

    fn put_part(&mut self, r: Reg, p: Part) -> Reg {
        match p {
            Part::None => return NONE,
            Part::Reg(r) => return r,
            Part::Int(n) => self.a.mov_i(r, n),
            Part::Sym(s, disp) => self.a.mov_sym(r, s, disp),
            Part::Stack(at) => {
                let m = self.local(at);
                self.a.load(Kind::I64, r, &Rm::M(m));
            }
            Part::Frame(at) => {
                let m = self.local(at);
                self.a.lea(W::W64, r, &m);
            }
        }
        r
    }

    /// The sum as a memory operand. Parts without a register are put into `r` and `tmp`, which may be the same when
    /// only one of them has none.
    fn operand(&mut self, s: &Sum, r: Reg, tmp: Reg) -> M {
        let base = self.put_part(if s.index == Part::Reg(r) { tmp } else { r }, s.base);
        let index = self.put_part(if base == r { tmp } else { r }, s.index);
        let m = match s.sym {
            Some(sym) => M::sym(sym, s.disp),
            None if base == RSP => self.local(s.disp),
            None => M::at(NONE, s.disp),
        };
        M { base, index, scale: s.scale, ..m }
    }

    /// Writes one register. Changes the flags. `tmp` is free.
    pub fn put(&mut self, r: Reg, from: &From, tmp: Reg) {
        match *from {
            From::Reg(s) => self.a.mov(W::W64, r, s),
            From::Stack(at) => {
                let m = self.local(at);
                self.a.load(Kind::I64, r, &Rm::M(m));
            }
            From::Int(0) => self.a.clear_reg(r),
            From::Int(n) => self.a.mov_i(r, n),
            From::Sym(s, disp) => self.a.mov_sym(r, s, disp),
            From::Frame(at) => {
                let m = self.local(at);
                self.a.lea(W::W64, r, &m);
            }
            From::Sum(ref s) => {
                let m = self.operand(s, r, tmp);
                self.a.lea(W::W64, r, &m);
            }
            From::Load(ref s, k) => {
                let m = self.operand(s, r, tmp);
                self.a.load(k, r, &Rm::M(m));
            }
        }
    }

    /// Fills the integer registers. Uses r10 and r11.
    fn put_ints(&mut self, copies: &mut Vec<(Reg, From)>) {
        let (mut pushed, mut r10_is_free) = (0, true);
        while !copies.is_empty() {
            let ready = (0..copies.len()).find(|&i| {
                let r = copies[i].0;
                copies.iter().enumerate().all(|(j, c)| i == j || !c.1.reads(r))
            });
            if let Some(i) = ready {
                let (r, from) = copies.swap_remove(i);
                self.put(r, &from, R11);
                continue;
            }
            // The old value of every register is still needed. Addresses that depend on one are computed in advance ...
            let depends = |f: &From| match f {
                From::Sum(s) | From::Load(s, _) => matches!((s.base, s.index), (Part::Reg(_), _) | (_, Part::Reg(_))),
                _ => false,
            };
            if let Some(c) = copies.iter_mut().find(|c| depends(&c.1)) {
                if r10_is_free {
                    r10_is_free = false;
                    self.put(R10, &c.1, R11);
                    c.1 = From::Reg(R10);
                } else {
                    // Only one part of it has no register, so r11 is enough.
                    self.put(R11, &c.1, R11);
                    self.a.push(R11);
                    self.moved += 8;
                    pushed += 8;
                    c.1 = From::Stack(-self.moved);
                }
                continue;
            }
            // ... and when all depend on one register each, they exchange their values.
            let (r, from) = copies.swap_remove(0);
            let From::Reg(s) = from else { unreachable!("somebody reads two registers then") };
            self.a.xchg(r, s);
            for c in copies.iter_mut() {
                match &mut c.1 {
                    From::Reg(x) if *x == r => *x = s,
                    From::Reg(x) if *x == s => *x = r,
                    _ => {}
                }
            }
        }
        self.move_rsp(pushed);
        self.moved -= pushed;
    }

    /// Fills the float registers. Uses xmm15.
    fn put_floats(&mut self, copies: &mut Vec<(Reg, FloatFrom)>) {
        while !copies.is_empty() {
            let ready = (0..copies.len()).find(|&i| {
                let r = FloatFrom::Reg(copies[i].0);
                copies.iter().enumerate().all(|(j, c)| i == j || c.1 != r)
            });
            let Some(i) = ready else {
                // A circle: one value steps aside.
                let r = copies[0].0;
                self.a.mov_f(XMM15, r);
                for c in copies.iter_mut().filter(|c| c.1 == FloatFrom::Reg(r)) {
                    c.1 = FloatFrom::Reg(XMM15);
                }
                continue;
            };
            let (x, from) = copies.swap_remove(i);
            match from {
                FloatFrom::Reg(s) => self.a.mov_f(x, s),
                FloatFrom::Stack(at) => {
                    let m = self.local(at);
                    self.a.load_f(F::F64, x, &m);
                }
                FloatFrom::Load(ref s, w) => {
                    let m = self.operand(s, R10, R11);
                    self.a.load_f(w, x, &m);
                }
                FloatFrom::Constant(v) => self.load_float(x, v),
            }
        }
    }

    fn put_all(&mut self, mut c: Copies) {
        self.put_floats(&mut c.floats);
        self.put_ints(&mut c.ints);
        *self.copies = c;
    }

    fn copies(&mut self) -> Copies {
        let mut c = std::mem::take(self.copies);
        c.ints.clear();
        c.floats.clear();
        c
    }

    // ----------------------------------------------------- start and return

    /// Brings the parameters from where the caller has put them to their places.
    pub fn parameters(&mut self) {
        let mut copies = self.copies();
        let (mut i, mut x, mut stack) = (0, 0, self.arguments_at());
        // Registers whose place is in the frame are stored at once, then they can be overwritten.
        for &v in &self.f.params {
            let (at, class) = (self.ra.loc(v), self.f.regs[v.0 as usize]);
            let n = if class == Class::Int { &mut i } else { &mut x };
            *n += 1;
            if class == Class::Int {
                let from = INT_ARGS.get(i - 1).map(|r| From::Reg(*r));
                let from = from.unwrap_or_else(|| {
                    stack += 8;
                    From::Stack(stack - 8)
                });
                match (at, from) {
                    (Loc::Reg(r), _) => copies.ints.push((r, from)),
                    (Loc::Spill(_), From::Reg(r)) => self.done(v, r),
                    (Loc::Spill(_), _) => {
                        self.put(R11, &from, R11);
                        self.done(v, R11);
                    }
                    _ => {}
                }
            } else {
                let from = if x <= FLOAT_ARGS {
                    FloatFrom::Reg(x as Reg - 1)
                } else {
                    stack += 8;
                    FloatFrom::Stack(stack - 8)
                };
                match (at, from) {
                    (Loc::Reg(r), _) => copies.floats.push((r, from)),
                    (Loc::Spill(_), FloatFrom::Reg(x)) => self.done_float(v, x),
                    (Loc::Spill(_), FloatFrom::Stack(at)) => {
                        let m = self.local(at);
                        self.a.load_f(F::F64, XMM15, &m);
                        self.done_float(v, XMM15);
                    }
                    _ => {}
                }
            }
        }
        self.put_all(copies);
    }

    /// Puts the results of the function where the caller expects them.
    pub fn results(&mut self, vs: &[V]) {
        let mut copies = self.copies();
        for &v in vs {
            if self.f.regs[v.0 as usize] == Class::Int {
                copies.ints.push((INT_RETS[copies.ints.len()], self.int_source(v)));
            } else {
                copies.floats.push((copies.floats.len() as Reg, self.float_source(v)));
            }
        }
        self.put_all(copies);
    }

    /// Brings the results of a call to their places.
    fn take_results(&mut self, rets: &[V]) {
        let mut copies = self.copies();
        let (mut i, mut x) = (0, 0);
        for &v in rets {
            let at = self.ra.loc(v);
            if self.f.regs[v.0 as usize] == Class::Int {
                i += 1;
                match at {
                    Loc::Reg(r) => copies.ints.push((r, From::Reg(INT_RETS[i - 1]))),
                    _ => self.done(v, INT_RETS[i - 1]),
                }
            } else {
                x += 1;
                match at {
                    Loc::Reg(r) => copies.floats.push((r, FloatFrom::Reg(x - 1))),
                    _ => self.done_float(v, x - 1),
                }
            }
        }
        self.put_all(copies);
    }

    // ---------------------------------------------------------------- calls

    /// Stores the arguments that do not fit in registers at `rsp`. Returns the copies for the others.
    fn arguments(&mut self, args: &[Arg]) -> Copies {
        let mut copies = self.copies();
        let mut stack = 0;
        for a in args {
            if let Arg::V(v) = a {
                if self.f.regs[v.0 as usize] == Class::Float {
                    let n = copies.floats.len();
                    if n < FLOAT_ARGS {
                        copies.floats.push((n as Reg, self.float_source(*v)));
                    } else {
                        let x = self.float(*v, XMM15);
                        self.a.store_f(F::F64, &M::at(RSP, stack), x);
                        stack += 8;
                    }
                    continue;
                }
            }
            let from = match a {
                Arg::V(v) => self.int_source(*v),
                Arg::Int(n) => From::Int(*n),
                Arg::Lea(a) => self.address_source(a),
            };
            if let Some(r) = INT_ARGS.get(copies.ints.len()) {
                copies.ints.push((*r, from));
                continue;
            }
            let m = M::at(RSP, stack);
            stack += 8;
            match from {
                From::Int(n) if i32::try_from(n).is_ok() => self.a.store_i(8, &m, n as i32),
                From::Reg(r) => self.a.store(8, &m, r),
                from => {
                    self.put(R11, &from, R10);
                    self.a.store(8, &m, R11);
                }
            }
        }
        copies
    }

    /// What is called, when the address does not need one of the registers for arguments. Otherwise it is added to the
    /// copies as rax.
    fn callee(&mut self, c: &Call, copies: &mut Copies) -> Callee2 {
        let taken = |r: Reg| INT_ARGS[..copies.ints.len()].contains(&r);
        let from = match c.to {
            Callee::Sym(s) => return Callee2::Sym(s),
            Callee::V(v) => match self.int_source(v) {
                From::Sym(s, 0) => return Callee2::Sym(s),
                From::Reg(r) if !taken(r) => return Callee2::Rm(Rm::R(r)),
                From::Stack(at) => return Callee2::Rm(Rm::M(self.local(at))),
                from => from,
            },
            Callee::Mem(ref a) => match self.address_source(a) {
                From::Sym(s, disp) => return Callee2::Rm(Rm::M(M::sym(s, disp))),
                From::Frame(at) => return Callee2::Rm(Rm::M(self.local(at))),
                From::Int(n) => return Callee2::Rm(Rm::M(M::at(NONE, n as i32))),
                From::Sum(s) => {
                    let free = |p| matches!(p, Part::None) || matches!(p, Part::Reg(r) if !taken(r));
                    if free(s.base) && free(s.index) {
                        return Callee2::Rm(Rm::M(self.operand(&s, R11, R11)));
                    }
                    From::Load(s, Kind::I64)
                }
                other => unreachable!("{other:?} is no address"),
            },
        };
        copies.ints.push((RAX, from));
        Callee2::Rm(Rm::R(RAX))
    }

    pub fn call_inst(&mut self, c: &Call) {
        let mut keep = self.ra.across(self.at) & CALLER_SAVED;
        for v in &c.rets {
            if let Loc::Reg(r) = self.ra.loc(*v) {
                keep &= !(int(r) << if self.f.regs[v.0 as usize] == Class::Float { 16 } else { 0 });
            }
        }
        if !c.cold && !self.cold {
            self.saved_registers(keep, true);
            self.call_now(c);
            return self.saved_registers(keep, false);
        }
        let (mut i, mut x) = (0usize, 0usize);
        for a in &c.args {
            match a {
                Arg::V(v) if self.f.regs[v.0 as usize] == Class::Float => x += 1,
                _ => i += 1,
            }
        }
        let stack = i.saturating_sub(INT_ARGS.len()) + x.saturating_sub(FLOAT_ARGS);
        let kept = self.keep(keep, stack as i32 * 8);
        self.call_now(c);
        self.give_back(kept);
    }

    fn call_now(&mut self, c: &Call) {
        let mut copies = self.arguments(&c.args);
        let to = self.callee(c, &mut copies);
        self.put_all(copies);
        match to {
            Callee2::Sym(s) => self.a.call_sym(s),
            Callee2::Rm(to) => self.a.call(&to),
        }
        self.take_results(&c.rets);
    }

    pub fn tail_call(&mut self, c: &Call) {
        let mut copies = self.arguments(&c.args);
        let to = match c.to {
            Callee::Sym(s) => Some(s),
            Callee::V(v) => match self.int_source(v) {
                From::Sym(s, 0) => Some(s),
                from => {
                    copies.ints.push((RAX, from));
                    None
                }
            },
            Callee::Mem(ref a) => {
                copies.ints.push((RAX, From::Load(self.sum(a), Kind::I64)));
                None
            }
        };
        self.put_all(copies);
        self.epilogue();
        match to {
            Some(s) => self.a.jmp_sym(s),
            None => self.a.jmp_to(RAX),
        }
    }

    // -------------------------------------------------------- saved registers

    /// Stores registers in the frame, or loads them again.
    fn saved_registers(&mut self, set: Set, store: bool) {
        for r in bits(set) {
            let m = self.local(self.save_at(r));
            match (r >= 16, store) {
                (false, true) => self.a.store(8, &m, r as Reg),
                (false, false) => self.a.load(Kind::I64, r as Reg, &Rm::M(m)),
                (true, true) => self.a.store_f(F::F64, &m, r as Reg - 16),
                (true, false) => self.a.load_f(F::F64, r as Reg - 16, &m),
            }
        }
    }

    /// Pushes registers and makes room for a call, `stack` bytes for its arguments included. Changes the flags.
    pub fn keep(&mut self, set: Set, stack: i32) -> Kept {
        let (ints, floats) = (set & 0xffff, set >> 16);
        // Bytes below the normal `rsp` that are in use.
        let red = (-self.moved).max(0);
        let mut extra = stack + 8 * floats.count_ones() as i32;
        if ints == 0 {
            extra += red;
        } else {
            self.move_rsp(-red);
            self.moved += red;
        }
        for r in bits(ints) {
            self.a.push(r as Reg);
            self.moved += 8;
        }
        if (self.depth() + extra) % 16 != 0 {
            extra += 8;
        }
        self.move_rsp(-extra);
        self.moved += extra;
        for (i, x) in bits(floats).enumerate() {
            self.a.store_f(F::F64, &M::at(RSP, stack + 8 * i as i32), x as Reg);
        }
        Kept { ints, floats, stack, extra }
    }

    pub fn give_back(&mut self, k: Kept) {
        for (i, x) in bits(k.floats).enumerate() {
            self.a.load_f(F::F64, x as Reg, &M::at(RSP, k.stack + 8 * i as i32));
        }
        self.move_rsp(k.extra);
        self.moved -= k.extra;
        for r in bits(k.ints).rev() {
            self.a.pop(r as Reg);
            self.moved -= 8;
        }
        let red = if self.is_red() { self.moved + self.frame.size } else { 0 };
        self.move_rsp(red);
        self.moved -= red;
    }

    /// Bytes between `rsp` and the multiple of 16 where the caller had it.
    pub fn depth(&self) -> i32 {
        self.arguments_at() + self.moved
    }

    // ---------------------------------------------------------- checked runs

    /// Calls a function of the runtime with an object and a size. Keeps all registers.
    pub fn checked_call(&mut self, f: Rt, object: Reg, size: Option<u32>) {
        let kept = self.keep(self.ra.across(self.at) & CALLER_SAVED, 0);
        self.a.mov(W::W64, RDI, object);
        if let Some(size) = size {
            self.a.mov_i(RSI, size as i64);
        }
        self.a.call_sym(f.sym());
        self.give_back(kept);
    }

    pub fn checked_release(&mut self, object: Reg, drop: Drop) {
        let skip = self.a.label();
        let kept = self.keep(self.ra.across(self.at) & CALLER_SAVED, 8);
        self.a.mov(W::W64, RDI, object);
        self.a.store(8, &M::at(RSP, 0), RDI);
        self.a.call_sym(Rt::wrk_checked_release.sym());
        self.a.test_i(1, &Rm::R(RAX), 1);
        self.a.jcc(C::E, skip);
        self.a.load(Kind::I64, RDI, &Rm::M(M::at(RSP, 0)));
        self.drop_rdi(drop);
        self.a.bind(skip);
        self.give_back(kept);
    }

    pub fn checked_alloc(&mut self, d: V, size: u32) {
        let r = self.target_reg(d, R10);
        let kept = self.keep(self.ra.across(self.at) & CALLER_SAVED & !int(r), 0);
        self.a.mov_i(RDI, size as i64);
        self.a.call_sym(Rt::wrk_checked_alloc.sym());
        self.a.mov(W::W64, r, RAX);
        self.give_back(kept);
        self.done(d, r);
    }

    /// Ends the life of the object in rdi.
    pub fn drop_rdi(&mut self, drop: Drop) {
        match drop {
            Drop::Fun(f) => self.a.call_sym(f),
            Drop::Class(table) => {
                self.a.load(Kind::U32, RAX, &Rm::M(M::at(RDI, 4)));
                let m = M { index: RAX, scale: 3, ..M::sym(table, 0) };
                self.a.call(&Rm::M(m));
            }
            Drop::Closure => self.a.call(&Rm::M(M::at(RDI, 16))),
        }
    }
}

/// What a call instruction refers to.
enum Callee2 {
    Sym(Sym),
    Rm(Rm),
}
