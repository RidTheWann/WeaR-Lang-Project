//! Runs MIR directly, as its documentation describes it.

use super::world::*;
use crate::mir::*;

pub struct Interp<'a, 'w> {
    pub funs: &'a [Fun],
    pub world: &'a mut World<'w>,
    /// Address of a symbol.
    pub address: &'a dyn Fn(Sym) -> u64,
    /// What lies at an address of a function.
    pub function_at: &'a dyn Fn(u64) -> Option<Sym>,
    /// Instructions that may still run.
    pub steps: u64,
    /// Functions that may still call each other.
    pub depth: u32,
    /// The slots of the functions that run now: start and end.
    pub stack: Vec<(u64, u64)>,
}

/// The program does something that valid programs do not. Goes back to whoever calls `catch_unwind`, without a message.
fn invalid(why: String) -> ! {
    std::panic::resume_unwind(Box::new(why))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stop {
    /// A panic of the program.
    Ended,
    /// It takes too long.
    Limit,
}

type Run<T> = Result<T, Stop>;

struct Frame<'a> {
    f: &'a Fun,
    regs: Vec<Option<u64>>,
    /// Sixteen bytes each, so that addresses are multiples of 16.
    memory: Vec<u128>,
    slots: Vec<u64>,
}

/// What ended a block.
enum Next {
    Block(B),
    Return(Vec<u64>),
}

pub fn f32_of(bits: u64) -> f32 {
    f32::from_bits(bits as u32)
}

pub fn f64_of(bits: u64) -> f64 {
    f64::from_bits(bits)
}

/// The low half, zero extended, for 32 bits.
fn cut(w: W, v: u64) -> u64 {
    if w == W::W32 { v as u32 as u64 } else { v }
}

fn compare(cc: Cc, a: i64, b: i64) -> bool {
    let (x, y) = (a as u64, b as u64);
    match cc {
        Cc::Eq => a == b,
        Cc::Ne => a != b,
        Cc::Lt => a < b,
        Cc::Le => a <= b,
        Cc::Gt => a > b,
        Cc::Ge => a >= b,
        Cc::B => x < y,
        Cc::Be => x <= y,
        Cc::A => x > y,
        Cc::Ae => x >= y,
    }
}

#[allow(clippy::neg_cmp_op_on_partial_ord)]
fn compare_floats(cc: Fcc, a: f64, b: f64) -> bool {
    match cc {
        Fcc::Eq => a == b,
        Fcc::Ne => a != b,
        Fcc::Lt => a < b,
        Fcc::Le => a <= b,
        Fcc::Gt => a > b,
        Fcc::Ge => a >= b,
        Fcc::Nlt => !(a < b),
        Fcc::Nle => !(a <= b),
        Fcc::Ngt => !(a > b),
        Fcc::Nge => !(a >= b),
    }
}

/// Loads and extends the integer kinds; the upper half of an `f32` is zero.
fn load(k: Kind, at: u64) -> u64 {
    match k {
        Kind::I8 => peek::<i8>(at) as u64,
        Kind::I16 => peek::<i16>(at) as u64,
        Kind::I32 => peek::<i32>(at) as u64,
        Kind::U8 => peek::<u8>(at) as u64,
        Kind::U16 => peek::<u16>(at) as u64,
        Kind::U32 | Kind::F32 => peek::<u32>(at) as u64,
        Kind::I64 | Kind::F64 => peek::<u64>(at),
    }
}

fn store(k: Kind, at: u64, v: u64) {
    match k.size() {
        1 => poke(at, v as u8),
        2 => poke(at, v as u16),
        4 => poke(at, v as u32),
        _ => poke(at, v),
    }
}

fn int_op(op: IntOp, w: W, a: u64, b: u64) -> u64 {
    let (x, y) = (cut(w, a), cut(w, b));
    let v = match op {
        IntOp::Add => x.wrapping_add(y),
        IntOp::Sub => x.wrapping_sub(y),
        IntOp::Mul => x.wrapping_mul(y),
        IntOp::And => x & y,
        IntOp::Or => x | y,
        IntOp::Xor => x ^ y,
        IntOp::Shl | IntOp::Shr | IntOp::Sar => {
            if y >= if w == W::W64 { 64 } else { 32 } {
                invalid(format!("shift by {y}"));
            }
            match (op, w) {
                (IntOp::Shl, _) => x << y,
                (IntOp::Shr, _) => x >> y,
                (_, W::W64) => (x as i64 >> y) as u64,
                (_, W::W32) => (x as i32 >> y) as u64,
            }
        }
    };
    cut(w, v)
}

/// Checks an address: it is in the memory of the program or in a slot.
fn check(base: u64, stack: &[(u64, u64)], at: u64, size: u32) -> u64 {
    let inside = |from: u64, to: u64| at >= from && at.checked_add(size as u64).is_some_and(|end| end <= to);
    if !inside(base, base + REGION as u64) && !stack.iter().any(|(from, to)| inside(*from, *to)) {
        invalid(format!("access to {at:#x}"));
    }
    at
}

impl<'a> Interp<'a, '_> {
    pub fn function(&mut self, n: usize, args: &[u64]) -> Run<Vec<u64>> {
        if self.depth == 0 {
            return Err(Stop::Limit);
        }
        self.depth -= 1;
        let result = self.blocks(&self.funs[n], args);
        self.depth += 1;
        result
    }

    fn blocks(&mut self, f: &'a Fun, args: &[u64]) -> Run<Vec<u64>> {
        let mut size = 0;
        let mut slots = vec![];
        for s in &f.slots {
            slots.push(size as u64);
            size += s.size.next_multiple_of(16) as usize;
        }
        let memory = vec![0xaaaa_aaaa_aaaa_aaaa_aaaa_aaaa_aaaa_aaaau128; size / 16];
        let base = memory.as_ptr() as u64;
        let slots = slots.into_iter().map(|s| s + base).collect();
        let mut fr = Frame { f, regs: vec![None; f.regs.len()], memory, slots };
        if args.len() != f.params.len() {
            invalid(format!("{} arguments for {}", args.len(), f.name));
        }
        for (v, a) in f.params.iter().zip(args) {
            fr.regs[v.0 as usize] = Some(*a);
        }
        self.stack.push((base, base + size as u64));
        let mut b = B(0);
        let result = loop {
            match self.block(&mut fr, &f.blocks[b.0 as usize]) {
                Ok(Next::Block(to)) => b = to,
                Ok(Next::Return(v)) => break Ok(v),
                Err(stop) => break Err(stop),
            }
        };
        self.stack.pop();
        // Whoever still uses an address in this frame should notice.
        fr.memory.fill(0xdddd_dddd_dddd_dddd_dddd_dddd_dddd_dddd);
        result
    }

    fn valid(&self, at: u64, size: u32) -> u64 {
        check(self.world.base, &self.stack, at, size)
    }

    fn block(&mut self, fr: &mut Frame, b: &'a Block) -> Run<Next> {
        for inst in &b.insts {
            self.steps = self.steps.checked_sub(1).ok_or(Stop::Limit)?;
            if let Inst::Exit { c, to } = inst {
                if self.cmp(fr, c) {
                    return Ok(Next::Block(*to));
                }
                continue;
            }
            self.inst(fr, inst)?;
        }
        self.steps = self.steps.checked_sub(1).ok_or(Stop::Limit)?;
        Ok(match &b.term {
            Term::Jump(b) => Next::Block(*b),
            Term::If { c, yes, no } => Next::Block(if self.cmp(fr, c) { *yes } else { *no }),
            Term::Ret(vs) => Next::Return(vs.iter().map(|v| fr.get(*v)).collect()),
            Term::TailCall(c) => Next::Return(self.call(fr, c)?),
            Term::Never => invalid(format!("{} goes on after a call that does not return", fr.f.name)),
        })
    }

    fn cmp(&mut self, fr: &Frame, c: &Cmp) -> bool {
        match *c {
            Cmp::Int { cc, w, a, b } => {
                let (a, b) = (fr.get(a), fr.opnd(b));
                match w {
                    W::W64 => compare(cc, a as i64, b as i64),
                    W::W32 => compare(cc, a as i32 as i64, b as i32 as i64),
                }
            }
            Cmp::Mem { cc, k, a, b, .. } => {
                let b = fr.opnd(b);
                let b = match k {
                    Kind::U8 => b as u8 as i64,
                    Kind::I32 => b as i32 as i64,
                    Kind::U32 => b as u32 as i64,
                    Kind::I64 => b as i64,
                    _ => invalid(format!("comparison with {k:?}")),
                };
                compare(cc, load(k, self.place(fr, &a, k.size())) as i64, b)
            }
            Cmp::Test { zero, w, a, b } => (cut(w, fr.get(a) & fr.opnd(b)) == 0) == zero,
            Cmp::Float { cc, w: F::F64, a, b } => compare_floats(cc, f64_of(fr.get(a)), f64_of(fr.get(b))),
            Cmp::Float { cc, w: F::F32, a, b } => {
                compare_floats(cc, f32_of(fr.get(a)) as f64, f32_of(fr.get(b)) as f64)
            }
        }
    }

    fn addr(&self, fr: &Frame, a: &Addr) -> u64 {
        let base = match a.base {
            Base::None => 0,
            Base::V(v) => fr.get(v),
            Base::Slot(s) => fr.slots[s.0 as usize],
            Base::Sym(s) => (self.address)(s),
        };
        let index = a.index.map_or(0, |(v, scale)| fr.get(v).wrapping_mul(scale as u64));
        base.wrapping_add(index).wrapping_add(a.disp as u64)
    }

    /// An address of this many bytes in the memory of the program.
    fn place(&self, fr: &Frame, a: &Addr, size: u32) -> u64 {
        self.valid(self.addr(fr, a), size)
    }

    fn call(&mut self, fr: &Frame, c: &Call) -> Run<Vec<u64>> {
        let args: Vec<u64> = c
            .args
            .iter()
            .map(|a| match a {
                Arg::V(v) => fr.get(*v),
                Arg::Int(n) => *n as u64,
                Arg::Lea(a) => self.addr(fr, a),
            })
            .collect();
        let to = match &c.to {
            Callee::Sym(s) => (self.address)(*s),
            Callee::V(v) => fr.get(*v),
            Callee::Mem(a) => peek(self.place(fr, a, 8)),
        };
        self.call_address(to, &args)
    }

    fn call_address(&mut self, to: u64, args: &[u64]) -> Run<Vec<u64>> {
        match (self.function_at)(to) {
            Some(Sym::Fun(n)) => self.function(n as usize, args),
            Some(Sym::Rt(n)) => {
                let base = self.world.base;
                let mut args = |types: &[Ty]| {
                    if types.len() != args.len() {
                        invalid(format!("{} arguments for the function {n}", args.len()));
                    }
                    for (t, a) in types.iter().zip(args) {
                        if matches!(t, Ty::Buffer(_)) || n == DROP {
                            check(base, &self.stack, *a, 16);
                        }
                    }
                    args.to_vec()
                };
                self.world.call(n, &mut args).map_err(|Ended| Stop::Ended)
            }
            other => invalid(format!("call of {to:#x}, which is {other:?}")),
        }
    }

    fn panic(&mut self, text: &str, loc: u32) -> Stop {
        self.world.log.push(Event::Panic(text.to_string(), loc));
        Stop::Ended
    }

    fn drop(&mut self, p: u64, drop: Drop) -> Run<()> {
        let to = match drop {
            Drop::Fun(f) => (self.address)(f),
            Drop::Class(table) => peek(self.valid((self.address)(table) + 8 * peek::<u32>(p + 4) as u64, 8)),
            Drop::Closure => peek(self.valid(p + 16, 8)),
        };
        self.call_address(to, &[p]).map(|_| ())
    }

    fn inst(&mut self, fr: &mut Frame, inst: &Inst) -> Run<()> {
        use Inst::*;
        match *inst {
            Int { d, v } => fr.set(d, v as u64),
            Float { d, v, w: F::F64 } => fr.set(d, v.to_bits()),
            Float { d, v, w: F::F32 } => fr.set(d, (v as f32).to_bits() as u64),
            Mov { d, s } => fr.set(d, fr.get(s)),
            Lea { d, a } => fr.set(d, self.addr(fr, &a)),
            Load { d, k, a, .. } => fr.set(d, load(k, self.place(fr, &a, k.size()))),
            Store { k, a, s, .. } => store(k, self.place(fr, &a, k.size()), fr.opnd(s)),
            Bin { op, w, d, a, b } => fr.set(d, int_op(op, w, fr.get(a), fr.opnd(b))),
            MulHigh { signed: true, d, a, b } => {
                fr.set(d, ((fr.get(a) as i64 as i128 * fr.get(b) as i64 as i128) >> 64) as u64)
            }
            MulHigh { signed: false, d, a, b } => {
                fr.set(d, ((fr.get(a) as u128 * fr.get(b) as u128) >> 64) as u64)
            }
            Neg { w, d, a } => fr.set(d, cut(w, fr.get(a).wrapping_neg())),
            Not { w, d, a } => fr.set(d, cut(w, !fr.get(a))),
            Ext { k, d, a } => {
                let v = fr.get(a);
                fr.set(
                    d,
                    match k {
                        Kind::I8 => v as i8 as u64,
                        Kind::I16 => v as i16 as u64,
                        Kind::I32 => v as i32 as u64,
                        Kind::U8 => v as u8 as u64,
                        Kind::U16 => v as u16 as u64,
                        Kind::U32 => v as u32 as u64,
                        _ => v,
                    },
                )
            }
            Set { d, ref c } => {
                let v = self.cmp(fr, c) as u64;
                fr.set(d, v);
            }
            Select { d, ref c, a, b } => {
                let (a, b) = (fr.get(a), fr.get(b));
                let v = if self.cmp(fr, c) { a } else { b };
                fr.set(d, v);
            }
            FloatBin { op, w: F::F64, d, a, b } => {
                let (a, b) = (f64_of(fr.get(a)), f64_of(fr.get(b)));
                let v = match op {
                    FloatOp::Add => a + b,
                    FloatOp::Sub => a - b,
                    FloatOp::Mul => a * b,
                    FloatOp::Div => a / b,
                };
                fr.set(d, v.to_bits());
            }
            FloatBin { op, w: F::F32, d, a, b } => {
                let (a, b) = (f32_of(fr.get(a)), f32_of(fr.get(b)));
                let v = match op {
                    FloatOp::Add => a + b,
                    FloatOp::Sub => a - b,
                    FloatOp::Mul => a * b,
                    FloatOp::Div => a / b,
                };
                fr.set(d, v.to_bits() as u64);
            }
            FloatFn { op, w: F::F64, d, a } => {
                let v = f64_of(fr.get(a));
                let v = match op {
                    self::FloatFn::Neg => -v,
                    self::FloatFn::Abs => v.abs(),
                    self::FloatFn::Sqrt => v.sqrt(),
                    self::FloatFn::Floor => v.floor(),
                    self::FloatFn::Ceil => v.ceil(),
                    self::FloatFn::Trunc => v.trunc(),
                    self::FloatFn::Round => v.round_ties_even(),
                };
                fr.set(d, v.to_bits());
            }
            FloatFn { op, w: F::F32, d, a } => {
                let v = f32_of(fr.get(a));
                let v = match op {
                    self::FloatFn::Neg => -v,
                    self::FloatFn::Abs => v.abs(),
                    self::FloatFn::Sqrt => v.sqrt(),
                    self::FloatFn::Floor => v.floor(),
                    self::FloatFn::Ceil => v.ceil(),
                    self::FloatFn::Trunc => v.trunc(),
                    self::FloatFn::Round => v.round_ties_even(),
                };
                fr.set(d, v.to_bits() as u64);
            }
            IntToFloat { signed, w, d, a } => {
                let v = fr.get(a);
                fr.set(
                    d,
                    match (signed, w) {
                        (true, F::F64) => (v as i64 as f64).to_bits(),
                        (false, F::F64) => (v as f64).to_bits(),
                        (true, F::F32) => (v as i64 as f32).to_bits() as u64,
                        (false, F::F32) => (v as f32).to_bits() as u64,
                    },
                )
            }
            FloatToFloat { to: F::F64, d, a } => fr.set(d, (f32_of(fr.get(a)) as f64).to_bits()),
            FloatToFloat { to: F::F32, d, a } => fr.set(d, (f64_of(fr.get(a)) as f32).to_bits() as u64),
            FloatToInt { k, w, d, a } => {
                // An `f64` holds every `f32`.
                let v = if w == F::F64 { f64_of(fr.get(a)) } else { f32_of(fr.get(a)) as f64 };
                fr.set(
                    d,
                    match k {
                        IntKind::I8 => v as i8 as u64,
                        IntKind::I16 => v as i16 as u64,
                        IntKind::I32 => v as i32 as u64,
                        IntKind::I64 => v as i64 as u64,
                        IntKind::U8 => v as u8 as u64,
                        IntKind::U16 => v as u16 as u64,
                        IntKind::U32 => v as u32 as u64,
                        IntKind::U64 => v as u64,
                    },
                )
            }
            Bits { d, a } => fr.set(d, fr.get(a)),
            Div { op, k, d, a, b, loc } => {
                let (a, b) = (number(k, fr.get(a)), number(k, fr.get(b)));
                if b == 0 {
                    return Err(self.panic("integer division by zero", loc));
                }
                let (mut q, mut r) = (a / b, a % b);
                if r != 0 && (r < 0) != (b < 0) {
                    q -= 1;
                    r += b;
                }
                fr.set(d, extend(k, if op == DivOp::Floor { q } else { r } as u64));
            }
            Shift { left, k, d, a, n, loc } => {
                let (a, n) = (number(k, fr.get(a)), number(k, fr.get(n)));
                if n < 0 {
                    return Err(self.panic("negative shift count", loc));
                }
                let v = match left {
                    true if n >= k.bits() as i128 => 0,
                    true => ((a as u128) << n) as u64,
                    false => (a >> n.min(127)) as u64,
                };
                fr.set(d, extend(k, v));
            }
            Index { d, i, ref len, loc } => {
                let (i, len) = (fr.get(i) as i64, peek::<i64>(self.place(fr, len, 8)));
                if len < 0 {
                    invalid(format!("length {len}"));
                }
                let at = if i < 0 { i.wrapping_add(len) } else { i };
                if !(0..len).contains(&at) {
                    self.world.log.push(Event::PanicIndex(i, len, loc));
                    return Err(Stop::Ended);
                }
                fr.set(d, at as u64);
            }
            Check { ref c, panic } => {
                if self.cmp(fr, c) {
                    let at = (self.address)(panic.msg);
                    let text: Vec<u8> = (0..40).map(|i| peek(at + i)).take_while(|c| *c != 0).collect();
                    return Err(self.panic(&String::from_utf8_lossy(&text), panic.loc));
                }
            }
            Retain { p, null, fixed } => {
                let p = self.object(fr, p, null, fixed);
                if p != 0 && peek::<u32>(p) >> 31 == 0 {
                    poke(p, peek::<u32>(p) + 1);
                }
            }
            Release { p, null, fixed, drop } => {
                let p = self.object(fr, p, null, fixed);
                if p != 0 && peek::<u32>(p) >> 31 == 0 {
                    let count = peek::<u32>(p) - 1;
                    poke(p, count);
                    if count == 0 {
                        self.drop(p, drop)?;
                    }
                }
            }
            Alloc { d, size } => fr.set(d, self.world.alloc(size)),
            Free { p, size } => {
                let p = self.valid(fr.get(p), size);
                self.world.free(p, size);
            }
            Exit { .. } => unreachable!("handled by the block"),
            Call(ref c) => {
                let rets = self.call(fr, c)?;
                if rets.len() < c.rets.len() {
                    invalid(format!("{} results from {inst:?}", rets.len()));
                }
                for (d, v) in c.rets.iter().zip(rets) {
                    fr.set(*d, v);
                }
            }
        }
        Ok(())
    }

    /// An object whose count is used: it must be what the instruction says.
    fn object(&self, fr: &Frame, p: V, null: bool, fixed: bool) -> u64 {
        let p = fr.get(p);
        if p == 0 && null {
            return 0;
        }
        let count: u32 = peek(self.valid(p, 32));
        if count == 0 || !fixed && count >> 31 != 0 {
            invalid(format!("object with the count {count:#x}"));
        }
        p
    }
}

/// The value of an integer that is extended as its kind says.
fn number(k: IntKind, v: u64) -> i128 {
    if extend(k, v) != v {
        invalid(format!("{v:#x} is no {k:?}"));
    }
    if k.signed() { v as i64 as i128 } else { v as i128 }
}

impl Frame<'_> {
    fn get(&self, v: V) -> u64 {
        self.regs[v.0 as usize].unwrap_or_else(|| invalid(format!("{v:?} has no value in {}", self.f.name)))
    }

    fn set(&mut self, v: V, x: u64) {
        self.regs[v.0 as usize] = Some(x);
    }

    fn opnd(&self, o: Opnd) -> u64 {
        match o {
            Opnd::V(v) => self.get(v),
            Opnd::I(n) => n as u64,
        }
    }
}
