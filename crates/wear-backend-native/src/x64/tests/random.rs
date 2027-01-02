//! Random programs that are valid and that end.

use super::world::*;
use crate::mir::*;
use crate::rt::Rt;

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }
    /// Less than `n`.
    pub fn below(&mut self, n: usize) -> usize {
        (((self.next() >> 32) * n as u64) >> 32) as usize
    }
    /// True in `n` of 100 cases.
    pub fn chance(&mut self, n: usize) -> bool {
        self.below(100) < n
    }
    pub fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

/// Numbers around the limits of something.
pub const INTS: [i64; 32] = [
    0,
    1,
    2,
    -1,
    -2,
    7,
    -7,
    31,
    32,
    63,
    64,
    127,
    128,
    -128,
    -129,
    255,
    256,
    32767,
    -32768,
    65535,
    i32::MAX as i64,
    i32::MIN as i64,
    1 << 31,
    u32::MAX as i64,
    1 << 32,
    i64::MAX,
    i64::MIN,
    i64::MIN + 1,
    // Without sign they lie exactly between two floats, or next to that.
    i64::MIN | 1 << 10,
    i64::MIN | 1 << 10 | 1,
    i64::MIN | 1 << 39 | 1,
    i64::MIN | 3 << 39,
];

pub const KINDS: [IntKind; 8] = [
    IntKind::I64,
    IntKind::U64,
    IntKind::I32,
    IntKind::U32,
    IntKind::I8,
    IntKind::U8,
    IntKind::I16,
    IntKind::U16,
];

pub const ALL_CC: [Cc; 10] = [Cc::Eq, Cc::Ne, Cc::Lt, Cc::Le, Cc::Gt, Cc::Ge, Cc::B, Cc::Be, Cc::A, Cc::Ae];

pub const ALL_FCC: [Fcc; 10] =
    [Fcc::Eq, Fcc::Ne, Fcc::Lt, Fcc::Le, Fcc::Gt, Fcc::Ge, Fcc::Nlt, Fcc::Nle, Fcc::Ngt, Fcc::Nge];

#[derive(Clone, Debug)]
pub struct Program {
    /// The first one is called by the test.
    pub funs: Vec<Fun>,
    pub sigs: Vec<Sig>,
    pub externals: Vec<Sig>,
    /// What [`TABLE`] contains.
    pub table: Vec<Sym>,
    pub args: Vec<u64>,
    /// For the contents of the memory.
    pub seed: u64,
}

/// Symbols whose numbers depend on the thread.
pub struct Places<'a> {
    /// Memory is used as the optimiser expects it: places are the same or do not overlap, and those with the same
    /// kind of base are at the same place if and only if their offsets are equal.
    pub orderly: bool,
    pub base: u64,
    pub data: &'a dyn Fn(u32) -> Sym,
    pub address: &'a dyn Fn(Sym) -> u64,
}

/// A register that the code may use now.
#[derive(Clone, Copy)]
struct Var {
    v: V,
    ty: Ty,
    /// Counters of loops must not be changed.
    fixed: bool,
}

struct Gen<'a> {
    rng: &'a mut Rng,
    places: &'a Places<'a>,
    sigs: &'a [Sig],
    externals: &'a [Sig],
    table: &'a [Sym],
    /// Number of this function. It calls only later ones, and itself with a counter.
    number: usize,
    f: Fun,
    cur: usize,
    depth: u8,
    cold: bool,
    vars: Vec<Var>,
    /// Operands are mostly among so many of the last variables.
    window: usize,
    /// Statements that may still be written.
    left: i32,
    nested: u32,
}

/// Types of parameters that functions of the program and the runtime have.
fn param(rng: &mut Rng) -> Ty {
    match rng.below(20) {
        0..=9 => Ty::Int(rng.pick(&KINDS)),
        10..=14 => Ty::F64,
        15 | 16 => Ty::F32,
        17 => Ty::Area(rng.pick(&CLASSES)),
        _ => Ty::Object { null: rng.chance(50), fixed: rng.chance(50) },
    }
}

fn result(rng: &mut Rng) -> Ty {
    match rng.below(10) {
        0..=5 => Ty::Int(rng.pick(&KINDS)),
        6 | 7 => Ty::F64,
        _ => Ty::F32,
    }
}

fn signature(rng: &mut Rng, most: usize, rets: usize) -> Sig {
    let n = if rng.chance(80) { rng.below(5) } else { rng.below(most + 1) };
    Sig { params: (0..n).map(|_| param(rng)).collect(), rets: (0..rng.below(rets + 1)).map(|_| result(rng)).collect() }
}

pub fn program(seed: u64, places: &Places) -> Program {
    let mut rng = Rng(seed);
    let mut externals = vec![Sig { params: vec![Ty::Object { null: false, fixed: false }], rets: vec![] }];
    for _ in 0..6 {
        let mut s = signature(&mut rng, 18, 2);
        // C returns at most two values of each class.
        if rng.chance(15) {
            s.rets = (0..rng.below(8)).map(|_| result(&mut rng)).collect();
            while s.rets.iter().filter(|t| t.class() == Class::Int).count() > MAX_INT_RETS {
                s.rets.pop();
            }
        }
        if rng.chance(30) {
            s.params.insert(rng.below(s.params.len() + 1), Ty::Buffer(rng.pick(&[8, 16])));
        }
        externals.push(s);
    }
    let count = 1 + rng.below(5);
    let mut sigs: Vec<Sig> = vec![];
    for n in 0..count {
        let mut s = signature(&mut rng, 20, 4);
        if n == 0 {
            s.params.retain(|t| !matches!(t, Ty::Object { .. }));
            s.params.truncate(6);
            s.rets = (0..1 + rng.below(6)).map(|_| result(&mut rng)).collect();
        } else if rng.chance(25) {
            // The same results as another one, for calls at the end.
            s.rets = sigs[rng.below(n)].rets.clone();
        } else if rng.chance(20) {
            // Ends the life of an object.
            s = externals[0].clone();
        }
        sigs.push(s);
    }
    let ends_objects: Vec<Sym> = std::iter::once(Sym::Rt(DROP))
        .chain((1..count).filter(|n| sigs[*n] == externals[0]).map(|n| Sym::Fun(n as u32)))
        .collect();
    let table: Vec<Sym> = (0..TABLE_SIZE).map(|_| rng.pick(&ends_objects)).collect();
    let mut funs = vec![];
    for number in 0..count {
        let mut g = Gen {
            places,
            sigs: &sigs,
            externals: &externals,
            table: &table,
            number,
            f: Fun { name: format!("f{number}"), ..Fun::default() },
            cur: 0,
            depth: 0,
            cold: false,
            vars: vec![],
            window: rng.pick(&[3, 5, 8, 14, 25, 50]),
            left: rng.pick(&[3, 8, 20, 50, 120]),
            nested: 0,
            rng: &mut rng,
        };
        g.function();
        funs.push(g.f);
    }
    let args = sigs[0].params.iter().map(|t| value(*t, rng.next(), places.base)).collect();
    Program { funs, sigs, externals, table, args, seed: rng.next() }
}

impl Gen<'_> {
    fn function(&mut self) {
        self.block();
        for t in self.sigs[self.number].params.clone() {
            let v = self.reg(t);
            self.f.params.push(v);
            self.vars.push(Var { v, ty: t, fixed: false });
        }
        if self.number > 0 && self.sigs[self.number] == self.externals[0] {
            // The count of the object becomes positive again.
            let p = self.f.params[0];
            let s = Opnd::I(1 + self.rng.below(3) as i32);
            self.push(Inst::Store { k: Kind::U32, a: Addr::v(p, 0), s, mem: Mem::Any });
        }
        for _ in 0..self.rng.below(4) {
            let align = self.rng.pick(&[8, 8, 16]);
            let size = self.rng.pick(&[16, 24, 32, 64, 40]);
            self.f.slots.push(SlotInfo { size, align });
            let s = Slot(self.f.slots.len() as u32 - 1);
            for i in 0..size / 8 {
                let s8 = self.opnd_of(IntKind::I64);
                self.push(Inst::Store { k: Kind::I64, a: Addr::slot(s, 8 * i as i32), s: s8, mem: Mem::Slot });
            }
        }
        if self.rng.chance(2) {
            // A frame of several pages. Nobody reads the slot.
            self.f.slots.push(SlotInfo { size: self.rng.pick(&[3000, 5000, 9000, 70000]), align: 8 });
        }
        // Many values that are live for a long time.
        for _ in 0..self.rng.below(self.window) {
            if self.rng.chance(60) { self.fresh_int() } else { self.fresh_float() };
        }
        while self.left > 0 {
            self.stmt();
        }
        self.finish();
    }

    // ------------------------------------------------------------- building

    fn reg(&mut self, t: Ty) -> V {
        self.f.regs.push(t.class());
        V(self.f.regs.len() as u32 - 1)
    }

    fn block(&mut self) -> B {
        self.f.blocks.push(Block { insts: vec![], term: Term::Never, cold: self.cold, depth: self.depth });
        B(self.f.blocks.len() as u32 - 1)
    }

    fn push(&mut self, i: Inst) {
        self.f.blocks[self.cur].insts.push(i);
    }

    fn end(&mut self, t: Term) {
        self.f.blocks[self.cur].term = t;
    }

    /// Where a result goes: a new register, or sometimes one that has a value already.
    fn dest(&mut self, t: Ty) -> V {
        if self.rng.chance(25) {
            let old: Vec<V> = self.vars.iter().filter(|x| x.ty == t && !x.fixed).map(|x| x.v).collect();
            if !old.is_empty() {
                return self.rng.pick(&old);
            }
        }
        self.reg(t)
    }

    /// The register has a value of this type from now on.
    fn known(&mut self, v: V, ty: Ty) -> V {
        if !self.vars.iter().any(|x| x.v == v) {
            self.vars.push(Var { v, ty, fixed: false });
        }
        v
    }

    fn some(&mut self, fits: impl Fn(Ty) -> bool) -> Option<V> {
        let all: Vec<V> = self.vars.iter().filter(|x| fits(x.ty)).map(|x| x.v).collect();
        if all.is_empty() {
            return None;
        }
        let from = if self.rng.chance(85) { all.len().saturating_sub(self.window) } else { 0 };
        Some(self.rng.pick(&all[from..]))
    }

    fn constant(&mut self) -> i64 {
        let r = self.rng.next();
        match self.rng.below(12) {
            0 => 0,
            1 => 1,
            2 => -1,
            3 => 1i64.wrapping_shl(r as u32 % 64),
            4 => 1i64.wrapping_shl(r as u32 % 64).wrapping_sub(1),
            5 => self.rng.pick(&INTS),
            6 => r as i64,
            7 => r as i32 as i64,
            8 => self.rng.pick(&[3, 5, 9, 7]),
            _ => (r % 24) as i64 - 8,
        }
    }

    fn small(&mut self) -> i32 {
        loop {
            if let Ok(n) = i32::try_from(self.constant()) {
                return n;
            }
        }
    }

    // --------------------------------------------------------------- values

    fn fresh_int(&mut self) -> V {
        let k = self.rng.pick(&KINDS);
        self.make_int(k)
    }

    /// A new value of a kind.
    fn make_int(&mut self, k: IntKind) -> V {
        let t = Ty::Int(k);
        let d = self.reg(t);
        match self.rng.below(4) {
            0 => {
                let c = self.rng.pick(&[Mem::Any, Mem::Elem, Mem::Field, Mem::Global, Mem::Const]);
                let kind = super::super::number::kind_of(k);
                let a = self.addr(c, 0, kind.size());
                self.push(Inst::Load { d, k: kind, a, mem: c });
            }
            1 if k.bits() < 64 => {
                let a = self.int();
                self.push(Inst::Ext { k: super::super::number::kind_of(k), d, a });
            }
            _ => {
                let v = extend(k, self.constant() as u64) as i64;
                self.push(Inst::Int { d, v });
            }
        }
        self.known(d, t)
    }

    /// A value of a kind, extended.
    fn int_of(&mut self, k: IntKind) -> V {
        if self.rng.chance(92) {
            if let Some(v) = self.some(|t| t == Ty::Int(k)) {
                return v;
            }
            if k.bits() < 64 {
                if let Some(a) = self.some(|t| matches!(t, Ty::Int(_))) {
                    let d = self.reg(Ty::Int(k));
                    self.push(Inst::Ext { k: super::super::number::kind_of(k), d, a });
                    return self.known(d, Ty::Int(k));
                }
            }
        }
        self.make_int(k)
    }

    /// Any integer.
    fn int(&mut self) -> V {
        if self.rng.chance(95) {
            if let Some(v) = self.some(|t| matches!(t, Ty::Int(_))) {
                return v;
            }
        }
        let d = self.reg(Ty::Int(IntKind::I64));
        let v = self.constant();
        self.push(Inst::Int { d, v });
        self.known(d, Ty::Int(IntKind::I64))
    }

    fn opnd(&mut self) -> Opnd {
        if self.rng.chance(40) { Opnd::I(self.small()) } else { Opnd::V(self.int()) }
    }

    fn opnd_of(&mut self, k: IntKind) -> Opnd {
        if self.rng.chance(30) { Opnd::I(self.rng.below(100) as i32) } else { Opnd::V(self.int_of(k)) }
    }

    fn fresh_float(&mut self) -> V {
        let w = self.width();
        self.make_float(w)
    }

    fn width(&mut self) -> F {
        if self.rng.chance(70) { F::F64 } else { F::F32 }
    }

    fn make_float(&mut self, w: F) -> V {
        let t = float_type(w);
        let d = self.reg(t);
        if self.rng.chance(50) {
            let c = self.rng.pick(&[Mem::Any, Mem::Elem, Mem::Field, Mem::Const]);
            let (part, k) = if w == F::F64 { (1, Kind::F64) } else { (2, Kind::F32) };
            let a = self.addr(c, part, k.size());
            self.push(Inst::Load { d, k, a, mem: c });
        } else {
            let v = if self.rng.chance(30) { 0.0 } else { self.rng.pick(&FLOATS) };
            self.push(Inst::Float { d, v, w });
        }
        self.known(d, t)
    }

    fn float(&mut self, w: F) -> V {
        if self.rng.chance(92) {
            if let Some(v) = self.some(|t| t == float_type(w)) {
                return v;
            }
        }
        self.make_float(w)
    }

    fn class(&mut self) -> Mem {
        self.rng.pick(&CLASSES)
    }

    /// An address in a part of the area of a class, with room for `size` bytes.
    fn addr(&mut self, c: Mem, part: usize, size: u32) -> Addr {
        let (from, room) = PARTS[part];
        if self.places.orderly {
            return self.orderly(c, from, room);
        }
        let mut index = None;
        let mut room = room;
        if self.rng.chance(40) {
            let v = self.index();
            index = Some((v, self.rng.pick(&[1, 2, 4, 8])));
            room -= 56;
        }
        // Floats must not be read at other places than they were written.
        let step = if part == 0 { size } else { 8 };
        if let (1 | 2, Some((_, scale))) = (part, &mut index) {
            *scale = 8;
        }
        let off = (self.rng.below((room / step) as usize) as u32 * step) as i32 + from as i32;
        let pointer = self.some(|t| t == Ty::Area(c));
        match (pointer, self.rng.below(4)) {
            (Some(p), 0 | 1) => Addr { base: Base::V(p), index, disp: off },
            (Some(p), 2) if index.is_none() => Addr { base: Base::None, index: Some((p, 1)), disp: off },
            (_, n) => {
                let s = (self.places.data)(area(c));
                if n == 3 {
                    let d = self.reg(Ty::Area(c));
                    self.push(Inst::Lea { d, a: Addr::sym(s, 0) });
                    self.known(d, Ty::Area(c));
                    return Addr { base: Base::V(d), index, disp: off };
                }
                Addr { base: Base::Sym(s), index, disp: off }
            }
        }
    }

    /// An address of eight bytes as real programs have them.
    fn orderly(&mut self, c: Mem, from: u32, room: u32) -> Addr {
        let words = room as usize / 8;
        let mut a = Addr { base: Base::None, index: None, disp: (from + 8 * self.rng.below(words) as u32) as i32 };
        if c == Mem::Elem && self.rng.chance(60) {
            // Elements of 32 bytes with four parts.
            let i = self.int();
            let d = self.reg(Ty::Int(IntKind::U8));
            self.push(Inst::Bin { op: IntOp::And, w: W::W64, d, a: i, b: Opnd::I(4) });
            a.index = Some((d, 8));
            a.disp = (from as usize + 64 * self.rng.below(words / 8) + 8 * self.rng.below(4)) as i32;
        }
        let pointer = self.some(|t| t == Ty::Area(c));
        let s = (self.places.data)(area(c));
        a.base = match (pointer, self.rng.below(3)) {
            (Some(p), 0 | 1) => Base::V(p),
            (_, 2) => {
                let d = self.reg(Ty::Area(c));
                self.push(Inst::Lea { d, a: Addr::sym(s, 0) });
                Base::V(self.known(d, Ty::Area(c)))
            }
            _ => Base::Sym(s),
        };
        a
    }

    /// A number from 0 to 7.
    fn index(&mut self) -> V {
        let a = self.int();
        let d = self.reg(Ty::Int(IntKind::U8));
        let w = self.rng.pick(&[W::W32, W::W64]);
        self.push(Inst::Bin { op: IntOp::And, w, d, a, b: Opnd::I(7) });
        d
    }

    fn slot_addr(&mut self) -> Option<Addr> {
        let n = self.f.slots.iter().filter(|s| s.size < 1000).count();
        if n == 0 {
            return None;
        }
        let s = self.rng.below(n);
        let words = self.f.slots[s].size as usize / 8;
        let a = Addr::slot(Slot(s as u32), 8 * self.rng.below(words) as i32);
        if self.f.slots[s].size == 64 && self.rng.chance(50) {
            return Some(Addr { index: Some((self.index(), 8)), disp: 0, ..a });
        }
        Some(a)
    }

    fn cmp(&mut self) -> Cmp {
        let cc = self.rng.pick(&ALL_CC);
        match self.rng.below(10) {
            0 => {
                // Bits that are looked at once.
                let (a, b) = (self.int(), self.opnd());
                let t = self.reg(Ty::Int(IntKind::I64));
                let (w, first) = (self.rng.pick(&[W::W32, W::W64]), self.rng.pick(&[W::W32, W::W64]));
                self.push(Inst::Bin { op: IntOp::And, w: first, d: t, a, b });
                if self.rng.chance(15) {
                    self.disturb(Mem::Any, Addr::sym((self.places.data)(area(Mem::Any)), 0), b);
                }
                let cc = if self.rng.chance(80) { self.rng.pick(&[Cc::Eq, Cc::Ne]) } else { cc };
                Cmp::Int { cc, w, a: t, b: Opnd::I(0) }
            }
            1..=3 => {
                let a = self.int();
                let b = if self.rng.chance(30) { Opnd::I(0) } else { self.opnd() };
                Cmp::Int { cc, w: self.rng.pick(&[W::W32, W::W64]), a, b }
            }
            4 | 5 => {
                let mem = self.class();
                let k = self.rng.pick(&[Kind::U8, Kind::I32, Kind::U32, Kind::I64]);
                let a = self.addr(mem, 0, k.size());
                let b = match k {
                    Kind::U8 if self.rng.chance(50) => Opnd::I(self.rng.below(256) as i32),
                    Kind::U8 => Opnd::V(self.int_of(IntKind::U8)),
                    Kind::I32 => self.opnd_of(IntKind::I32),
                    Kind::U32 => self.opnd_of(IntKind::U32),
                    _ => self.opnd(),
                };
                Cmp::Mem { cc, k, a, b, mem }
            }
            6 => {
                let a = self.int();
                let b = self.opnd();
                Cmp::Test { zero: self.rng.chance(50), w: self.rng.pick(&[W::W32, W::W64]), a, b }
            }
            _ => {
                let w = self.width();
                let a = self.float(w);
                let b = self.float(w);
                Cmp::Float { cc: self.rng.pick(&ALL_FCC), w, a, b }
            }
        }
    }

    /// A condition that is rarely true.
    fn rare(&mut self) -> Cmp {
        if self.rng.chance(20) {
            return self.cmp();
        }
        let a = self.int();
        match self.rng.below(3) {
            0 => Cmp::Int { cc: Cc::Eq, w: W::W64, a, b: Opnd::I(self.rng.below(1000) as i32 + 300) },
            1 => Cmp::Mem {
                cc: Cc::Ne,
                k: Kind::I64,
                a: Addr::sym(Rt::wr_err.sym(), 0),
                b: Opnd::I(0),
                mem: Mem::Any,
            },
            _ => Cmp::Test { zero: false, w: W::W32, a, b: Opnd::I(self.rng.pick(&[0x40, 0x4000, 0x40_0000])) },
        }
    }

    // ----------------------------------------------------------- statements

    fn stmt(&mut self) {
        self.left -= 1;
        let i64s = Ty::Int(IntKind::I64);
        let u32s = Ty::Int(IntKind::U32);
        match self.rng.below(100) {
            0..=19 => {
                let op = self.rng.pick(&[
                    IntOp::Add,
                    IntOp::Add,
                    IntOp::Sub,
                    IntOp::Sub,
                    IntOp::Mul,
                    IntOp::And,
                    IntOp::Or,
                    IntOp::Xor,
                    IntOp::Shl,
                    IntOp::Shr,
                    IntOp::Sar,
                ]);
                let w = self.rng.pick(&[W::W32, W::W64, W::W64]);
                let a = self.int();
                let b = if matches!(op, IntOp::Shl | IntOp::Shr | IntOp::Sar) { self.count(w) } else { self.opnd() };
                let t = if w == W::W32 { u32s } else { i64s };
                let d = self.dest(t);
                self.push(Inst::Bin { op, w, d, a, b });
                self.known(d, t);
            }
            20..=22 => {
                let (a, b) = (self.int(), self.int());
                let d = self.dest(i64s);
                let signed = self.rng.chance(50);
                self.push(Inst::MulHigh { signed, d, a, b });
                self.known(d, i64s);
            }
            23 | 24 => {
                let a = self.int();
                let w = self.rng.pick(&[W::W32, W::W64]);
                let t = if w == W::W32 { u32s } else { i64s };
                let d = self.dest(t);
                let neg = self.rng.chance(50);
                self.push(if neg { Inst::Neg { w, d, a } } else { Inst::Not { w, d, a } });
                self.known(d, t);
            }
            25 | 26 => {
                let k = self.rng.pick(&KINDS);
                let a = self.int();
                let d = self.dest(Ty::Int(k));
                self.push(Inst::Ext { k: super::super::number::kind_of(k), d, a });
                self.known(d, Ty::Int(k));
            }
            27..=29 => {
                let c = self.cmp();
                let d = self.dest(Ty::Int(IntKind::U8));
                self.push(Inst::Set { d, c });
                self.known(d, Ty::Int(IntKind::U8));
            }
            30..=33 => self.select(),
            34..=36 => self.copy(),
            37..=45 => self.float_stmt(),
            46..=51 => self.memory(),
            52..=54 if self.depth > 0 => self.element(None),
            52..=55 => self.old_value(),
            56..=63 => self.checked_number(),
            64 => {
                let c = self.rare();
                let n = self.rng.below(8) as u32;
                let panic = Panic { msg: (self.places.data)(TEXTS + 16 * n), loc: self.rng.below(1 << 24) as u32 };
                self.push(Inst::Check { c, panic });
            }
            65..=69 => self.count_object(),
            70..=72 => self.block_of_memory(),
            73..=80 => self.call_stmt(),
            81..=86 => self.exit(),
            87..=93 => self.branch(),
            _ => self.repeat(),
        }
    }

    /// The count of a shift, less than the width.
    fn count(&mut self, w: W) -> Opnd {
        let most = if w == W::W64 { 63 } else { 31 };
        if self.rng.chance(40) {
            return Opnd::I(self.rng.pick(&[0, 1, 2, 3, 31, most, most - 1, 8, 16]));
        }
        let a = self.int();
        let d = self.reg(Ty::Int(IntKind::U8));
        self.push(Inst::Bin { op: IntOp::And, w: W::W32, d, a, b: Opnd::I(most) });
        Opnd::V(d)
    }

    fn select(&mut self) {
        let c = self.cmp();
        let (t, mut a, mut b) = if self.rng.chance(60) {
            let k = self.rng.pick(&KINDS);
            (Ty::Int(k), self.int_of(k), self.int_of(k))
        } else {
            let w = self.width();
            (float_type(w), self.float(w), self.float(w))
        };
        if let Cmp::Float { w, a: x, b: y, .. } = c {
            // The smaller one or the bigger one.
            if t == float_type(w) && self.rng.chance(60) {
                (a, b) = if self.rng.chance(50) { (x, y) } else { (y, x) };
            }
        }
        let d = self.dest(t);
        self.push(Inst::Select { d, c, a, b });
        self.known(d, t);
    }

    fn copy(&mut self) {
        let Some(s) = self.some(|t| !matches!(t, Ty::Area(_))) else { return };
        let ty = self.vars.iter().find(|x| x.v == s).unwrap().ty;
        let d = self.dest(ty);
        self.push(Inst::Mov { d, s });
        self.known(d, ty);
        if self.rng.chance(30) {
            // Exchanges two values.
            let Some(x) = self.some(|t| t == ty) else { return };
            if self.vars.iter().any(|v| (v.v == x || v.v == d) && v.fixed) {
                return;
            }
            let t = self.reg(ty);
            self.push(Inst::Mov { d: t, s: d });
            self.push(Inst::Mov { d, s: x });
            self.push(Inst::Mov { d: x, s: t });
        }
    }

    fn float_stmt(&mut self) {
        let w = self.width();
        let t = float_type(w);
        let inst = match self.rng.below(12) {
            0..=5 => {
                let op = self.rng.pick(&[FloatOp::Add, FloatOp::Sub, FloatOp::Mul, FloatOp::Div]);
                let (a, b) = (self.float(w), self.float(w));
                Inst::FloatBin { op, w, d: self.dest(t), a, b }
            }
            6 | 7 => {
                let op = self.rng.pick(&[
                    FloatFn::Neg,
                    FloatFn::Abs,
                    FloatFn::Sqrt,
                    FloatFn::Floor,
                    FloatFn::Ceil,
                    FloatFn::Trunc,
                    FloatFn::Round,
                ]);
                let a = self.float(w);
                Inst::FloatFn { op, w, d: self.dest(t), a }
            }
            8 => {
                let signed = self.rng.chance(60);
                let a = self.int_of(if signed { IntKind::I64 } else { IntKind::U64 });
                Inst::IntToFloat { signed, w, d: self.dest(t), a }
            }
            9 => {
                let a = self.float(if w == F::F64 { F::F32 } else { F::F64 });
                Inst::FloatToFloat { to: w, d: self.dest(t), a }
            }
            10 => {
                let k = self.rng.pick(&KINDS);
                let a = self.float(w);
                let d = self.dest(Ty::Int(k));
                self.push(Inst::FloatToInt { k, w, d, a });
                self.known(d, Ty::Int(k));
                return;
            }
            _ => {
                // The bits of NaN are not defined, so there is another value for it.
                let a = self.float(F::F64);
                let z = self.reg(Ty::F64);
                let v = self.rng.pick(&[0.0, 1.0, 5.5]);
                self.push(Inst::Float { d: z, v, w: F::F64 });
                let x = self.reg(Ty::F64);
                let c = Cmp::Float { cc: Fcc::Eq, w: F::F64, a, b: a };
                self.push(Inst::Select { d: x, c, a, b: z });
                let d = self.dest(Ty::Int(IntKind::I64));
                self.push(Inst::Bits { d, a: x });
                self.known(d, Ty::Int(IntKind::I64));
                return;
            }
        };
        let mut d = V(0);
        inst.defs(&mut |v| d = v);
        self.push(inst);
        self.known(d, t);
    }

    fn memory(&mut self) {
        let place = self.class();
        // An access that may refer to anything.
        let mem = if self.rng.chance(20) { Mem::Any } else { place };
        match self.rng.below(10) {
            0..=2 => {
                // Loads that are used at once.
                let k = self.rng.pick(&KINDS);
                let kind = super::super::number::kind_of(k);
                let a = self.addr(place, 0, kind.size());
                let d = self.dest(Ty::Int(k));
                self.push(Inst::Load { d, k: kind, a, mem });
                self.known(d, Ty::Int(k));
                if self.rng.chance(60) {
                    let b = Opnd::V(self.int());
                    let r = self.dest(Ty::Int(IntKind::I64));
                    let op = self.rng.pick(&[IntOp::Add, IntOp::Sub, IntOp::And, IntOp::Mul, IntOp::Xor]);
                    self.push(Inst::Bin { op, w: W::W64, d: r, a: d, b });
                    self.known(r, Ty::Int(IntKind::I64));
                }
            }
            3 | 4 if place != Mem::Const => {
                let k = self.rng.pick(&[Kind::U8, Kind::U16, Kind::U32, Kind::I64]);
                let s = self.opnd();
                let a = self.addr(place, 0, k.size());
                self.push(Inst::Store { k, a, s, mem });
            }
            5 if place != Mem::Const => self.change(place, mem),
            6 | 7 => {
                let w = self.width();
                let (part, k) = if w == F::F64 { (1, Kind::F64) } else { (2, Kind::F32) };
                let a = self.addr(place, part, k.size());
                if place != Mem::Const && self.rng.chance(50) {
                    let s = Opnd::V(self.float(w));
                    self.push(Inst::Store { k, a, s, mem });
                } else {
                    let d = self.dest(float_type(w));
                    self.push(Inst::Load { d, k, a, mem });
                    self.known(d, float_type(w));
                }
            }
            _ => {
                let Some(a) = self.slot_addr() else { return };
                if self.rng.chance(50) {
                    let s = self.opnd();
                    self.push(Inst::Store { k: Kind::I64, a, s, mem: Mem::Slot });
                } else {
                    let d = self.dest(Ty::Int(IntKind::I64));
                    self.push(Inst::Load { d, k: Kind::I64, a, mem: Mem::Slot });
                    self.known(d, Ty::Int(IntKind::I64));
                }
            }
        }
    }

    /// Reads, changes and writes the same place, mostly in a way that one instruction can do.
    fn change(&mut self, place: Mem, mem: Mem) {
        let (from, to, w) = self.rng.pick(&[
            (Kind::I64, Kind::I64, W::W64),
            (Kind::I64, Kind::I64, W::W64),
            (Kind::I64, Kind::I64, W::W32),
            (Kind::U32, Kind::I32, W::W32),
            (Kind::I32, Kind::U32, W::W64),
            (Kind::U8, Kind::U8, W::W32),
            (Kind::I8, Kind::U8, W::W64),
            (Kind::I16, Kind::I16, W::W64),
            // These are no change of one place.
            (Kind::U8, Kind::I64, W::W64),
            (Kind::I64, Kind::I32, W::W32),
        ]);
        let a = self.addr(place, 0, from.size().max(to.size()));
        let t = Ty::Int(IntKind::I64);
        let (x, y) = (self.reg(t), self.reg(t));
        let b = if self.rng.chance(20) { Opnd::V(self.loaded(t)) } else { self.opnd() };
        let op = self.rng.pick(&[IntOp::Add, IntOp::Sub, IntOp::Or, IntOp::And, IntOp::Xor, IntOp::Mul]);
        self.push(Inst::Load { d: x, k: from, a, mem });
        if self.rng.chance(15) {
            self.disturb(place, a, b);
        }
        let (l, r) = match b {
            Opnd::V(b) if self.rng.chance(40) => (b, Opnd::V(x)),
            b => (x, b),
        };
        self.push(Inst::Bin { op, w, d: y, a: l, b: r });
        if self.rng.chance(15) {
            self.disturb(place, a, b);
        }
        self.push(Inst::Store { k: to, a, s: Opnd::V(y), mem });
    }

    /// Changes something that the instructions around it depend on: the operand, the index of the address, the memory.
    fn disturb(&mut self, place: Mem, a: Addr, b: Opnd) {
        let free = |g: &Self, v: V| !g.vars.iter().any(|x| x.v == v && (x.fixed || x.ty != Ty::Int(IntKind::I64)));
        match (self.rng.below(3), a.index, b) {
            (0, _, Opnd::V(b)) if free(self, b) => {
                let v = self.constant();
                self.push(Inst::Int { d: b, v });
            }
            (1, Some((v, _)), _) if !self.vars.iter().any(|x| x.v == v) => {
                let number = self.int();
                self.push(Inst::Bin { op: IntOp::And, w: W::W64, d: v, a: number, b: Opnd::I(7) });
            }
            _ => {
                let s = self.opnd();
                let mem = self.rng.pick(&[place, Mem::Any]);
                self.push(Inst::Store { k: Kind::I64, a: Addr { disp: a.disp & !7, ..a }, s, mem });
            }
        }
    }

    /// A value from memory that the caller uses once.
    fn loaded(&mut self, t: Ty) -> V {
        let (part, k) = match t {
            Ty::F64 => (1, Kind::F64),
            Ty::F32 => (2, Kind::F32),
            Ty::Int(k) => (0, super::super::number::kind_of(k)),
            t => unreachable!("{t:?} is not loaded"),
        };
        let mem = self.class();
        let a = self.addr(mem, part, k.size());
        let d = self.reg(t);
        self.push(Inst::Load { d, k, a, mem });
        d
    }

    /// A value for an argument or a result.
    fn passed(&mut self, t: Ty) -> V {
        match t {
            _ if self.rng.chance(25) => self.loaded(t),
            Ty::Int(k) => self.int_of(k),
            Ty::F32 => self.float(F::F32),
            _ => self.float(F::F64),
        }
    }

    /// Loads a value and changes the memory or the address before the value is used.
    fn old_value(&mut self) {
        let place = self.class();
        let float = self.rng.chance(40);
        let (part, k, t) = if float { (1, Kind::F64, Ty::F64) } else { (0, Kind::I64, Ty::Int(IntKind::I64)) };
        let (x, y) = if float { (self.float(F::F64), self.float(F::F64)) } else { (self.int(), self.int()) };
        let number = self.int();
        let a = self.addr(place, part, 8);
        // One of the two says what it refers to, or both, or none.
        let tags = self.rng.pick(&[(place, Mem::Any), (Mem::Any, place), (place, place), (Mem::Any, Mem::Any)]);
        let old = self.reg(t);
        self.push(Inst::Load { d: old, k, a, mem: tags.0 });
        match (self.rng.below(4), a.index) {
            (0 | 1, Some((v, _))) if self.f.regs[v.0 as usize] == Class::Int && !self.vars.iter().any(|x| x.v == v) => {
                self.push(Inst::Bin { op: IntOp::And, w: W::W64, d: v, a: number, b: Opnd::I(7) })
            }
            (0..=2, _) if place != Mem::Const => self.push(Inst::Store { k, a, s: Opnd::V(x), mem: tags.1 }),
            _ => {
                let to = Callee::Sym(Sym::Rt(DROP));
                let p = (self.places.data)(OBJECTS);
                let args = vec![Arg::Lea(Addr::sym(p, 0))];
                self.push(Inst::Call(Box::new(Call { to, args, rets: vec![], cold: self.cold })));
            }
        }
        let (d, use_of_it) = (self.dest(t), self.rng.below(3));
        self.push(match (float, use_of_it) {
            (false, 0) => Inst::Bin { op: IntOp::Sub, w: W::W64, d, a: y, b: Opnd::V(old) },
            (false, 1) => Inst::Mov { d, s: old },
            (false, _) => {
                let c = Cmp::Int { cc: Cc::Lt, w: W::W64, a: old, b: Opnd::V(y) };
                Inst::Select { d, c, a: x, b: y }
            }
            (true, 0) => Inst::FloatBin { op: FloatOp::Sub, w: F::F64, d, a: y, b: old },
            (true, 1) => Inst::Mov { d, s: old },
            (true, _) => {
                let c = Cmp::Float { cc: Fcc::Le, w: F::F64, a: old, b: y };
                Inst::Select { d, c, a: x, b: y }
            }
        });
        self.known(d, t);
    }

    /// A position that is checked and then used in an address, with other instructions around it. `outer`: a position
    /// that is still in use.
    fn element(&mut self, outer: Option<V>) {
        let t = Ty::Int(IntKind::I64);
        let i = if self.rng.chance(50) {
            let (i, x) = (self.reg(t), self.index());
            let b = Opnd::I(self.rng.pick(&[0, -4, -8, -1]));
            self.push(Inst::Bin { op: IntOp::Add, w: W::W64, d: i, a: x, b });
            i
        } else {
            self.index()
        };
        // It lives longer, so it cannot share its register.
        self.known(i, t);
        let len = Addr::sym((self.places.data)(LENS), 8 * (2 * self.rng.below(8) as i32 + 1));
        let d = self.reg(t);
        let loc = self.rng.below(1 << 24) as u32;
        self.push(Inst::Index { d, i, len, loc });
        for _ in 0..1 + self.rng.below(3) {
            let mem = self.class();
            let (float, place) = (self.rng.chance(30), (self.places.data)(area(mem)));
            let a = Addr { base: Base::Sym(place), index: Some((d, 8)), disp: if float { 0x200 } else { 8 } };
            let (k, t) = if float { (Kind::F64, Ty::F64) } else { (Kind::I64, t) };
            match self.rng.below(if mem == Mem::Const { 2 } else { 5 }) {
                0 | 1 => {
                    let x = self.reg(t);
                    self.push(Inst::Load { d: x, k, a, mem });
                    if self.rng.chance(50) {
                        self.known(x, t);
                    } else if float {
                        let (y, b) = (self.dest(t), self.float(F::F64));
                        self.push(Inst::FloatBin { op: FloatOp::Mul, w: F::F64, d: y, a: x, b });
                        self.known(y, t);
                    } else {
                        let (y, a) = (self.dest(t), self.int());
                        self.push(Inst::Bin { op: IntOp::Sub, w: W::W64, d: y, a, b: Opnd::V(x) });
                        self.known(y, t);
                    }
                }
                2 => {
                    let s = Opnd::V(if float { self.float(F::F64) } else { self.int() });
                    self.push(Inst::Store { k, a, s, mem });
                }
                3 if !float => {
                    let (x, y) = (self.reg(t), self.reg(t));
                    self.push(Inst::Load { d: x, k, a, mem });
                    let b = self.opnd();
                    self.push(Inst::Bin { op: IntOp::Add, w: W::W64, d: y, a: x, b });
                    self.push(Inst::Store { k, a, s: Opnd::V(y), mem });
                }
                _ => {
                    // The result may be used in any way.
                    let t = Ty::Int(IntKind::I64);
                    let y = self.dest(t);
                    let b = match outer {
                        Some(v) if self.rng.chance(60) => Opnd::V(v),
                        _ => self.opnd(),
                    };
                    self.push(Inst::Bin { op: IntOp::Add, w: W::W64, d: y, a: d, b });
                    self.known(y, t);
                }
            }
            if self.rng.chance(25) {
                self.element(Some(d));
            } else if self.rng.chance(25) {
                self.copy();
            } else if self.rng.chance(25) {
                // The count needs a certain register.
                let (a, b) = (self.int(), self.count(W::W64));
                let y = self.dest(Ty::Int(IntKind::I64));
                self.push(Inst::Bin { op: IntOp::Shr, w: W::W64, d: y, a, b });
                self.known(y, Ty::Int(IntKind::I64));
            }
        }
        if self.rng.chance(15) {
            self.known(d, t);
        } else if self.rng.chance(30) {
            // The last reader ends the block.
            let c = Cmp::Int { cc: Cc::Eq, w: W::W64, a: d, b: Opnd::I(1) };
            let (yes, no) = (self.block(), self.block());
            self.end(Term::If { c, yes, no });
            self.cur = yes.0 as usize;
            self.end(Term::Jump(no));
            self.cur = no.0 as usize;
        }
    }

    /// Division, shifts and positions, which may panic.
    fn checked_number(&mut self) {
        let k = self.rng.pick(&KINDS);
        let t = Ty::Int(k);
        let loc = self.rng.below(1 << 24) as u32;
        let kind = super::super::number::kind_of(k);
        match self.rng.below(10) {
            0..=3 => {
                let a = self.int_of(k);
                let mut b = self.int_of(k);
                if self.rng.chance(90) {
                    // Not zero.
                    let (x, y) = (self.reg(t), self.reg(t));
                    self.push(Inst::Bin { op: IntOp::Or, w: W::W64, d: x, a: b, b: Opnd::I(1) });
                    self.push(Inst::Ext { k: kind, d: y, a: x });
                    b = y;
                }
                let d = self.dest(t);
                let op = self.rng.pick(&[DivOp::Floor, DivOp::Mod]);
                self.push(Inst::Div { op, k, d, a, b, loc });
                self.known(d, t);
            }
            4..=6 => {
                let a = self.int_of(k);
                let mut n = self.int_of(k);
                if self.rng.chance(90) {
                    let x = self.reg(t);
                    let b = Opnd::I(self.rng.pick(&[31, 63, 127, 15, 7]));
                    self.push(Inst::Bin { op: IntOp::And, w: W::W64, d: x, a: n, b });
                    n = x;
                }
                let d = self.dest(t);
                let left = self.rng.chance(50);
                self.push(Inst::Shift { left, k, d, a, n, loc });
                self.known(d, t);
            }
            _ => {
                let t = Ty::Int(IntKind::I64);
                let i = if self.rng.chance(40) {
                    let d = self.reg(t);
                    let v = self.rng.pick(&[0, 1, 2, -1, -2, 3, 7, -3, 5]);
                    self.push(Inst::Int { d, v });
                    d
                } else if self.rng.chance(90) {
                    self.index()
                } else {
                    self.int_of(IntKind::I64)
                };
                let mut len = Addr::sym((self.places.data)(LENS), 8 * self.rng.below(16) as i32);
                if self.rng.chance(40) {
                    len = Addr { index: Some((self.index(), 8)), disp: 8 * self.rng.below(8) as i32, ..len };
                }
                if self.rng.chance(40) {
                    let p = self.reg(t);
                    self.push(Inst::Lea { d: p, a: Addr::sym((self.places.data)(LENS), 0) });
                    len.base = Base::V(p);
                }
                let d = self.dest(t);
                self.push(Inst::Index { d, i, len, loc });
                self.known(d, t);
            }
        }
    }

    fn object(&mut self) -> (V, bool, bool) {
        if let Some(v) = self.some(|t| matches!(t, Ty::Object { .. })) {
            if self.rng.chance(70) {
                if let Some(Var { ty: Ty::Object { null, fixed }, .. }) = self.vars.iter().find(|x| x.v == v) {
                    return (v, *null, *fixed);
                }
            }
        }
        let (null, fixed) = (self.rng.chance(50), self.rng.chance(50));
        let t = Ty::Object { null, fixed };
        let d = self.dest(t);
        let at = value(t, self.rng.next(), self.places.base);
        if at == 0 {
            self.push(Inst::Int { d, v: 0 });
        } else {
            let s = (self.places.data)((at - self.places.base) as u32);
            self.push(Inst::Lea { d, a: Addr::sym(s, 0) });
        }
        self.known(d, t);
        (d, null, fixed)
    }

    fn count_object(&mut self) {
        let (p, null, fixed) = self.object();
        if self.rng.chance(40) {
            return self.push(Inst::Retain { p, null, fixed });
        }
        let drop = match self.rng.below(3) {
            0 => {
                // Functions of the program only call later ones.
                let earlier = |s: &Sym| matches!(s, Sym::Fun(n) if *n <= self.number as u32);
                let all: Vec<Sym> = self.table.iter().copied().filter(|s| !earlier(s)).collect();
                Drop::Fun(if all.is_empty() { Sym::Rt(DROP) } else { self.rng.pick(&all) })
            }
            _ if self.number != 0 => Drop::Fun(Sym::Rt(DROP)),
            1 => Drop::Class((self.places.data)(TABLE)),
            _ => Drop::Closure,
        };
        self.push(Inst::Release { p, null, fixed, drop });
    }

    /// Reads a part of an object that never changes, ends the life of the object, and uses the value only then.
    fn last_look(&mut self) {
        let t = Ty::Int(IntKind::I64);
        let p = self.reg(Ty::Int(IntKind::U64));
        self.push(Inst::Alloc { d: p, size: 32 });
        let counted = self.rng.chance(50);
        if counted {
            self.push(Inst::Store { k: Kind::I64, a: Addr::v(p, 0), s: Opnd::I(1), mem: Mem::Field });
        }
        let a = Addr::v(p, if counted { 8 } else { 0 });
        let s = self.opnd();
        self.push(Inst::Store { k: Kind::I64, a, s, mem: Mem::Const });
        let (x, y) = (self.int(), self.reg(t));
        self.push(Inst::Load { d: y, k: Kind::I64, a, mem: Mem::Const });
        let (null, fixed) = (self.rng.chance(50), self.rng.chance(50));
        self.push(if counted {
            Inst::Release { p, null, fixed, drop: Drop::Fun(Sym::Rt(DROP)) }
        } else {
            Inst::Free { p, size: 32 }
        });
        if self.rng.chance(30) {
            self.known(y, t);
            return;
        }
        let d = self.dest(t);
        self.push(Inst::Bin { op: IntOp::Sub, w: W::W64, d, a: x, b: Opnd::V(y) });
        self.known(d, t);
    }

    fn block_of_memory(&mut self) {
        if self.rng.chance(30) {
            return self.last_look();
        }
        let t = Ty::Int(IntKind::U64);
        let p = self.reg(t);
        let size = self.rng.pick(&[8, 16, 24, 32, 40, 100, 130, 257, 600, 1024]);
        self.push(Inst::Alloc { d: p, size });
        let words = size as usize / 8;
        for _ in 0..1 + self.rng.below(3) {
            let s = self.opnd();
            let a = Addr::v(p, 8 * self.rng.below(words) as i32);
            self.push(Inst::Store { k: Kind::I64, a, s, mem: Mem::Field });
        }
        let at = Addr::v(p, 8 * self.rng.below(words) as i32);
        let s = self.opnd();
        self.push(Inst::Store { k: Kind::I64, a: at, s, mem: Mem::Field });
        let now = self.vars.len();
        if self.rng.chance(50) {
            self.stmt();
        }
        // The statement may have ended in another block, so nothing new is used behind it.
        self.vars.truncate(now);
        let d = self.dest(Ty::Int(IntKind::I64));
        self.push(Inst::Load { d, k: Kind::I64, a: at, mem: Mem::Field });
        self.known(d, Ty::Int(IntKind::I64));
        if self.rng.chance(80) {
            self.push(Inst::Free { p, size });
        }
    }

    fn arg(&mut self, t: Ty) -> Arg {
        match t {
            Ty::Int(IntKind::I64) if self.rng.chance(25) => Arg::Int(self.constant()),
            Ty::Int(_) | Ty::F32 | Ty::F64 => Arg::V(self.passed(t)),
            Ty::Area(c) => {
                if let (Some(v), true) = (self.some(|x| x == t), self.rng.chance(50)) {
                    return Arg::V(v);
                }
                Arg::Lea(Addr::sym((self.places.data)(area(c)), 0))
            }
            Ty::Object { null, fixed } => {
                let found = self.some(|x| matches!(x, Ty::Object { null: a, fixed: b } if a <= null && b <= fixed));
                if let (Some(v), true) = (found, self.rng.chance(60)) {
                    return Arg::V(v);
                }
                let at = value(t, self.rng.next(), self.places.base);
                if at == 0 {
                    return Arg::Int(0);
                }
                Arg::Lea(Addr::sym((self.places.data)((at - self.places.base) as u32), 0))
            }
            Ty::Buffer(align) => {
                // At the start of a slot, or in the area of a class with a sum of registers.
                let n = self.f.slots.iter().filter(|s| s.size < 1000).count();
                let found = (0..n).find(|s| self.f.slots[*s].align >= align);
                if let (Some(s), true) = (found, self.rng.chance(70)) {
                    return Arg::Lea(Addr::slot(Slot(s as u32), 0));
                }
                let i = self.index();
                let base = (self.places.data)(area(Mem::Any));
                if self.rng.chance(50) {
                    let d = self.reg(Ty::Area(Mem::Any));
                    self.push(Inst::Lea { d, a: Addr::sym(base, 0) });
                    let twice = self.reg(Ty::Int(IntKind::U8));
                    self.push(Inst::Bin { op: IntOp::Add, w: W::W64, d: twice, a: i, b: Opnd::V(i) });
                    return Arg::Lea(Addr { base: Base::V(d), index: Some((twice, 8)), disp: 16 });
                }
                Arg::Lea(Addr::sym(base, 16 * self.rng.below(8) as i32))
            }
        }
    }

    fn args(&mut self, sig: &Sig) -> Vec<Arg> {
        sig.params.iter().map(|t| self.arg(*t)).collect()
    }

    /// Something to call: where it is, and its types.
    fn callee(&mut self) -> (Callee, Sig) {
        let later = self.sigs.len() - self.number - 1;
        if later > 0 && self.rng.chance(40) {
            let n = self.number + 1 + self.rng.below(later);
            let (to, sig) = (Sym::Fun(n as u32), self.sigs[n].clone());
            if self.rng.chance(25) {
                let v = self.reg(Ty::Int(IntKind::U64));
                self.push(Inst::Lea { d: v, a: Addr::sym(to, 0) });
                return (Callee::V(v), sig);
            }
            return (Callee::Sym(to), sig);
        }
        let n = self.rng.below(self.externals.len());
        let (to, sig) = (Sym::Rt(MADE_UP + n as u16), self.externals[n].clone());
        let at = (self.places.address)(to);
        let to = match self.rng.below(5) {
            0 => Callee::Sym(Sym::Abs(at as u32)),
            1 => {
                let d = self.reg(Ty::Int(IntKind::U64));
                self.push(Inst::Int { d, v: at as i64 });
                Callee::V(d)
            }
            2 => {
                // Through memory.
                let mem = Mem::Any;
                let a = self.addr(mem, 0, 8);
                self.push(Inst::Store { k: Kind::I64, a, s: Opnd::I(at as i32), mem });
                if self.rng.chance(50) {
                    let d = self.reg(Ty::Int(IntKind::U64));
                    self.push(Inst::Load { d, k: Kind::I64, a, mem });
                    Callee::V(d)
                } else {
                    Callee::Mem(a)
                }
            }
            _ => Callee::Sym(to),
        };
        (to, sig)
    }

    fn call_stmt(&mut self) {
        // The arguments come first: making them may write to the memory through which the call goes.
        let (now, known) = (self.f.blocks[self.cur].insts.len(), self.vars.len());
        let (to, sig) = self.callee();
        let prepare = self.f.blocks[self.cur].insts.split_off(now);
        let vars = self.vars.split_off(known);
        let args = self.args(&sig);
        self.f.blocks[self.cur].insts.extend(prepare);
        self.vars.extend(vars);
        // Short results of C are not extended.
        let mut rets = vec![];
        let mut extended = vec![];
        let keep = if self.rng.chance(85) { sig.rets.len() } else { self.rng.below(sig.rets.len() + 1) };
        for t in &sig.rets[..keep] {
            match t {
                Ty::Int(k) if k.bits() < 64 => {
                    let v = self.reg(*t);
                    rets.push(v);
                    extended.push((v, *k));
                }
                t => {
                    let mut d = self.dest(*t);
                    if rets.contains(&d) {
                        d = self.reg(*t);
                    }
                    rets.push(d);
                }
            }
        }
        for (v, t) in rets.iter().zip(&sig.rets) {
            if !matches!(t, Ty::Int(k) if k.bits() < 64) {
                self.known(*v, *t);
            }
        }
        let cold = self.rng.chance(30);
        self.push(Inst::Call(Box::new(Call { to, args, rets, cold })));
        for (a, k) in extended {
            let d = self.dest(Ty::Int(k));
            self.push(Inst::Ext { k: super::super::number::kind_of(k), d, a });
            self.known(d, Ty::Int(k));
        }
    }

    // -------------------------------------------------------- flow of control

    fn some_stmts(&mut self, most: usize) {
        self.nested += 1;
        for _ in 0..self.rng.below(most + 1) {
            if self.left > 0 && self.nested < 6 {
                self.stmt();
            }
        }
        self.nested -= 1;
    }

    /// A way to cold code, which comes back a little later or not at all.
    fn exit(&mut self) {
        let c = self.rare();
        let was_cold = std::mem::replace(&mut self.cold, true);
        let pad = self.block();
        self.cold = was_cold;
        self.push(Inst::Exit { c, to: pad });
        let vars = self.vars.clone();
        self.some_stmts(4);
        let back = self.block();
        self.end(Term::Jump(back));
        self.cur = pad.0 as usize;
        self.vars = vars.clone();
        self.cold = true;
        self.some_stmts(3);
        if self.rng.chance(40) {
            self.finish();
        } else {
            self.end(Term::Jump(back));
        }
        self.cold = was_cold;
        self.cur = back.0 as usize;
        self.vars = vars;
    }

    fn branch(&mut self) {
        let c = self.cmp();
        let vars = self.vars.clone();
        let was_cold = self.cold;
        let yes = self.block();
        self.cold |= self.rng.chance(15);
        let no = self.block();
        let no_is_cold = std::mem::replace(&mut self.cold, was_cold);
        let back = self.block();
        let other = self.rng.chance(60);
        let (a, b) = if other { (yes, no) } else { (yes, back) };
        let same = self.rng.chance(50);
        self.end(if same { Term::If { c, yes: a, no: b } } else { Term::If { c: c.negate(), yes: b, no: a } });
        self.cur = yes.0 as usize;
        self.some_stmts(4);
        self.end(Term::Jump(back));
        self.vars = vars.clone();
        self.cur = no.0 as usize;
        self.cold = no_is_cold;
        self.some_stmts(4);
        if self.rng.chance(15) {
            self.finish();
        } else {
            self.end(Term::Jump(back));
        }
        self.cold = was_cold;
        self.cur = back.0 as usize;
        self.vars = vars;
    }

    /// A loop that runs a few times.
    fn repeat(&mut self) {
        if self.depth >= 3 {
            return;
        }
        let t = Ty::Int(IntKind::I64);
        let i = self.reg(t);
        let n = self.rng.pick(&[0, 1, 2, 3, 5]);
        self.push(Inst::Int { d: i, v: n });
        self.vars.push(Var { v: i, ty: t, fixed: true });
        let vars = self.vars.clone();
        let up = self.rng.chance(40);
        let limit = self.reg(t);
        if up {
            // Counts from -n to 0 or to a limit in a register.
            self.push(Inst::Int { d: i, v: 0 });
            self.push(Inst::Int { d: limit, v: n });
        }
        self.depth += 1;
        let (head, body) = (self.block(), self.block());
        self.depth -= 1;
        let out = self.block();
        let first = self.rng.chance(70);
        self.end(Term::Jump(if first { head } else { body }));
        self.depth += 1;
        self.cur = head.0 as usize;
        if self.rng.chance(20) {
            self.some_stmts(2);
        }
        let (cc, b) = if up { (Cc::Lt, Opnd::V(limit)) } else { (Cc::Gt, Opnd::I(0)) };
        self.end(Term::If { c: Cmp::Int { cc, w: W::W64, a: i, b }, yes: body, no: out });
        self.vars = vars.clone();
        self.cur = body.0 as usize;
        self.some_stmts(7);
        if self.rng.chance(30) {
            // Leaves the loop early.
            let c = self.rare();
            let more = self.block();
            self.end(Term::If { c, yes: out, no: more });
            self.cur = more.0 as usize;
        }
        let op = if up { IntOp::Add } else { IntOp::Sub };
        self.push(Inst::Bin { op, w: W::W64, d: i, a: i, b: Opnd::I(1) });
        self.end(Term::Jump(head));
        self.depth -= 1;
        self.cur = out.0 as usize;
        self.vars = vars;
    }

    /// Ends the function.
    fn finish(&mut self) {
        let sig = self.sigs[self.number].clone();
        if self.rng.chance(25) {
            // Another function returns in place of this one.
            let same: Vec<usize> = (self.number + 1..self.sigs.len())
                .filter(|n| self.sigs[*n].rets == sig.rets && in_registers(&self.sigs[*n]))
                .collect();
            if !same.is_empty() {
                let n = self.rng.pick(&same);
                let args = self.args(&self.sigs[n].clone());
                let to = Sym::Fun(n as u32);
                let to = match self.rng.below(3) {
                    0 => {
                        let v = self.reg(Ty::Int(IntKind::U64));
                        self.push(Inst::Lea { d: v, a: Addr::sym(to, 0) });
                        Callee::V(v)
                    }
                    1 => {
                        let v = self.reg(Ty::Int(IntKind::U64));
                        self.push(Inst::Lea { d: v, a: Addr::sym(to, 0) });
                        let a = self.addr(Mem::Any, 0, 8);
                        self.push(Inst::Store { k: Kind::I64, a, s: Opnd::V(v), mem: Mem::Any });
                        Callee::Mem(a)
                    }
                    _ => Callee::Sym(to),
                };
                return self.end(Term::TailCall(Box::new(Call { to, args, rets: vec![], cold: false })));
            }
        }
        if self.cold && self.rng.chance(20) {
            let args = vec![
                Arg::Lea(Addr::sym((self.places.data)(TEXTS), 0)),
                Arg::Int(self.rng.below(1 << 24) as i64),
            ];
            let to = Callee::Sym(Rt::wr_panic.sym());
            self.push(Inst::Call(Box::new(Call { to, args, rets: vec![], cold: true })));
            return self.end(Term::Never);
        }
        let vs = sig.rets.iter().map(|t| self.passed(*t)).collect();
        self.end(Term::Ret(vs));
    }
}

fn float_type(w: F) -> Ty {
    if w == F::F64 { Ty::F64 } else { Ty::F32 }
}

/// All arguments travel in registers, and none points to memory of the caller.
fn in_registers(s: &Sig) -> bool {
    let ints = s.params.iter().filter(|t| t.class() == Class::Int).count();
    ints <= 6 && s.params.len() - ints <= 8 && !s.params.iter().any(|t| matches!(t, Ty::Buffer(_)))
}
