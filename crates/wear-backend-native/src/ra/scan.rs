//! First step: the order of the blocks, and flat lists of what the instructions read and write.

use super::live::Seg;
use super::*;
use crate::mir;

// What is known about an instruction, bits of `Ra::info`.
/// A call that destroys registers, and that runs often enough to care.
pub const CALL: u16 = 1;
/// Destroys rax and rdx.
pub const FIXED: u16 = 2;
/// Needs something in rcx.
pub const COUNT: u16 = 4;
/// Can be left out when nobody reads the result.
pub const PURE: u16 = 8;
/// Nothing is written for it.
pub const GONE: u16 = 16;
/// Leaves the block when a condition is true.
pub const EXIT: u16 = 32;
/// May change any memory, or end the life of an object.
const BARRIER: u16 = 64;
/// Changes memory of the class in the upper bits.
const STORES: u16 = 128;
/// Contains a load already.
const FOLDED: u16 = 256;
/// Loads some of its operands before it does anything else, as many as there are.
pub const LOADS: u16 = 512;
const CLASS_SHIFT: u32 = 12;

// An operand is the number of a virtual register and some of these bits.
pub const NUMBER: u32 = (1 << 24) - 1;
/// Written, not read.
pub const DEF: u32 = 1 << 31;
/// Needed after something was written.
pub const LATE: u32 = 1 << 30;
/// Can be read from memory without an extra instruction.
pub const MEM: u32 = 1 << 29;
/// A small constant is part of the instruction.
pub const IMM: u32 = 1 << 28;
/// Part of an address.
pub const ADDRESS: u32 = 1 << 27;
// What kind of load the instruction can contain.
const FOLD_SHIFT: u32 = 24;
const FOLD: u32 = 7 << FOLD_SHIFT;
const LOW8: u32 = 1 << FOLD_SHIFT;
const LOW16: u32 = 2 << FOLD_SHIFT;
const LOW32: u32 = 3 << FOLD_SHIFT;
const ALL64: u32 = 4 << FOLD_SHIFT;
const AS_F32: u32 = 5 << FOLD_SHIFT;
const AS_F64: u32 = 6 << FOLD_SHIFT;
/// Of any size, and extended.
const ANY: u32 = 7 << FOLD_SHIFT;

/// A load moves over at most so many instructions.
const FAR: u32 = 12;

#[derive(Clone, Copy, Default)]
pub struct Var {
    pub defs: u32,
    pub uses: u32,
    /// Last instruction that writes it, and the last one that reads it.
    pub def_at: u32,
    pub use_at: u32,
    /// Segment and block of the last write seen, and segment of the last read, counted from 1.
    def_seg: u32,
    use_seg: u32,
    def_block: u32,
    /// Number in the sets of live registers + 1. 0: it is never live where a block starts.
    pub global: u32,
    /// Number in `consts` + 1.
    pub known: u32,
    /// Number in `folds` + 1.
    pub fold: u32,
}

#[derive(Clone, Copy)]
pub struct LoadAt {
    v: V,
    at: u32,
    block: u32,
    kind: Kind,
    mem: Mem,
}

fn fold_int(w: W) -> u32 {
    if w == W::W64 { ALL64 } else { LOW32 }
}

fn fold_float(w: F) -> u32 {
    if w == F::F64 { AS_F64 } else { AS_F32 }
}

fn fits(load: Kind, want: u32) -> bool {
    if want == ANY {
        return true;
    }
    match load {
        Kind::F32 => want == AS_F32,
        Kind::F64 => want == AS_F64,
        k => match want {
            LOW8 => true,
            LOW16 => k.size() >= 2,
            LOW32 => k.size() >= 4,
            ALL64 => k.size() == 8,
            _ => false,
        },
    }
}

impl Ra {
    pub(super) fn scan(&mut self, f: &Fun) {
        assert!(f.regs.len() <= NUMBER as usize, "function with too many registers");
        self.place_blocks(f);
        self.info.clear();
        self.ops_at.clear();
        self.ops.clear();
        self.vars.clear();
        self.vars.resize(f.regs.len(), Var::default());
        self.lives.clear();
        self.lives.resize(f.regs.len(), live::Life::default());
        self.loads.clear();
        self.stores.clear();
        self.tests.clear();
        self.moves.clear();
        self.hints.clear();
        self.consts.clear();
        self.folds.clear();
        self.calls.clear();
        self.tail_call = false;
        self.segs.clear();
        self.seg_at.clear();
        self.events.clear();
        self.globals.clear();
        self.succs.clear();

        self.segs.push(Seg { exit: NOWHERE });
        let mut s = Scan { ra: self, f, block: 0, serial: 0, freq: ONCE };
        s.params();
        for i in 0..s.ra.order.len() {
            let b = s.ra.order[i];
            s.block = b;
            s.serial = i as u32 + 1;
            s.freq = s.ra.freq[b as usize];
            s.ra.seg_at.push(s.ra.segs.len() as u32);
            s.ra.segs.push(Seg { exit: NOWHERE });
            let block = &f.blocks[b as usize];
            for inst in &block.insts {
                let at = s.ra.ops.len() as u32;
                s.ra.ops_at.push(at);
                let info = s.inst(inst);
                s.ra.info.push(info);
            }
            let at = s.ra.ops.len() as u32;
            s.ra.ops_at.push(at);
            let info = s.term(&block.term);
            let (mut next, mut n) = ([NOWHERE; 2], 0);
            block.term.targets(&mut |t| {
                next[n] = s.goes_to(t);
                n += 1;
            });
            s.ra.succs.push(next);
            s.ra.info.push(info);
        }
        self.seg_at.push(self.segs.len() as u32);
        self.ops_at.push(self.ops.len() as u32);
        for (i, (v, _)) in self.consts.iter().enumerate() {
            let var = &mut self.vars[v.0 as usize];
            if var.defs == 1 {
                var.known = i as u32 + 1;
            }
        }
        self.fold_tests(f);
        self.fold_changes(f);
        self.fold_loads(f);
    }

    /// Fills `order`, `forward`, `freq` and `first`.
    fn place_blocks(&mut self, f: &Fun) {
        let n = f.blocks.len();
        self.forward.clear();
        for i in 0..n as u32 {
            let mut to = i;
            // A program may contain an empty endless loop.
            for _ in 0..n.min(64) {
                let b = &f.blocks[to as usize];
                match b.term {
                    Term::Jump(t) if b.insts.is_empty() => to = t.0,
                    _ => break,
                }
            }
            self.forward.push(to);
        }

        // Blocks that are reached get a number for the time being.
        self.first.clear();
        self.first.resize(n, NOWHERE);
        self.first[0] = 0;
        self.todo.clear();
        self.todo.push(0);
        while let Some(b) = self.todo.pop() {
            let block = &f.blocks[b as usize];
            let mut reach = |t: B| {
                let t = self.forward[t.0 as usize];
                if self.first[t as usize] == NOWHERE {
                    self.first[t as usize] = 0;
                    self.todo.push(t);
                }
            };
            for inst in &block.insts {
                if let Inst::Exit { to, .. } = inst {
                    reach(*to);
                }
            }
            block.term.targets(&mut reach);
        }
        self.order.clear();
        self.order.extend((0..n as u32).filter(|b| {
            let i = *b as usize;
            *b == 0 || self.first[i] != NOWHERE && !f.blocks[i].cold && self.forward[i] == *b
        }));
        // Parts of 64, before the depth is taken into account. Both ways of a branch are equally likely, unless one is
        // cold or leaves a loop.
        self.freq.clear();
        self.freq.resize(n, 0);
        self.freq[0] = ONCE;
        for &b in &self.order {
            let block = &f.blocks[b as usize];
            let p = self.freq[b as usize].clamp(4, ONCE);
            let mut add = |t: u32, p: u32| {
                if t > b {
                    let q = &mut self.freq[t as usize];
                    *q = (*q + p).min(ONCE);
                }
            };
            match block.term {
                Term::Jump(t) => add(self.forward[t.0 as usize], p),
                Term::If { yes, no, .. } => {
                    let (yes, no) = (self.forward[yes.0 as usize], self.forward[no.0 as usize]);
                    let (y, n) = (&f.blocks[yes as usize], &f.blocks[no as usize]);
                    let p = if y.cold || n.cold || y.depth != n.depth { p } else { p / 2 };
                    add(yes, p);
                    add(no, p);
                }
                _ => {}
            }
            self.freq[b as usize] = p << (3 * block.depth.min(6));
        }
        for b in 1..n as u32 {
            let i = b as usize;
            if self.first[i] != NOWHERE && f.blocks[i].cold && self.forward[i] == b {
                self.order.push(b);
                self.freq[i] = 1;
            }
        }
        let mut at = 1;
        self.cold_from = u32::MAX;
        self.loops = false;
        for &b in &self.order {
            let block = &f.blocks[b as usize];
            if block.cold && b != 0 {
                self.cold_from = self.cold_from.min(2 * at);
            }
            self.first[b as usize] = at;
            at += block.insts.len() as u32 + 1;
        }
    }

    /// The register if it is written once and read once, both in the same block.
    fn once(&self, v: V) -> Option<Var> {
        let var = self.vars[v.0 as usize];
        (var.defs == 1 && var.uses == 1 && var.global == 0).then_some(var)
    }

    /// The instruction with this number becomes part of `user`.
    fn fold(&mut self, v: V, at: u32, block: u32, user: u32) {
        self.folds.push((block, at - self.first[block as usize]));
        self.vars[v.0 as usize].fold = self.folds.len() as u32;
        self.info[at as usize] |= GONE;
        self.info[user as usize] |= FOLDED;
    }

    pub(super) fn ops(&self, i: u32) -> &[u32] {
        &self.ops[self.ops_at[i as usize] as usize..self.ops_at[i as usize + 1] as usize]
    }

    /// Something between `from` and `to` changes an operand of instruction `from`, or memory of the class `mem`. What
    /// never changes may still go away with its object.
    fn changes(&self, from: u32, to: u32, mem: Mem) -> bool {
        (from + 1..to).any(|i| {
            let info = self.info[i as usize];
            let class = info >> CLASS_SHIFT;
            let same = mem == Mem::Any || class == Mem::Any as u16 || class == mem as u16;
            info & BARRIER != 0
                || info & STORES != 0 && mem != Mem::Const && same
                || self.ops(i).iter().any(|d| {
                    d & DEF != 0 && self.ops(from).iter().any(|a| a & NUMBER == d & NUMBER)
                })
        })
    }

    /// `and` in front of a comparison of the result with 0: one `test` does both.
    fn fold_tests(&mut self, f: &Fun) {
        for i in 0..self.tests.len() {
            let (v, at, block) = self.tests[i];
            let Some(var) = self.once(v) else { continue };
            let k = var.def_at - self.first[block as usize];
            let is_and = matches!(f.blocks[block as usize].insts[k as usize], Inst::Bin { op: IntOp::And, .. });
            if is_and && var.def_at + 1 == at {
                self.fold(v, var.def_at, block, at);
            }
        }
    }

    /// Load, operation and store at one address become one instruction.
    fn fold_changes(&mut self, f: &Fun) {
        for i in 0..self.stores.len() {
            let (v, at, block) = self.stores[i];
            let Some(var) = self.once(v) else { continue };
            let first = self.first[block as usize];
            let inst = |i: u32| &f.blocks[block as usize].insts[(i - first) as usize];
            let Inst::Store { k, ref a, mem, .. } = *inst(at) else { continue };
            let Inst::Bin { op, w, a: x, b, .. } = *inst(var.def_at) else { continue };
            let simple = matches!(op, IntOp::Add | IntOp::Sub | IntOp::And | IntOp::Or | IntOp::Xor);
            if !simple || !matches!((k.size(), w), (1 | 4, _) | (8, W::W64)) {
                continue;
            }
            let loaded = |x: V| {
                let load = self.once(x)?.def_at;
                let same = matches!(inst(load), Inst::Load { k: from, a: b, .. } if from.size() == k.size() && a == b);
                (same && at - load <= FAR).then_some((x, load))
            };
            let other = if let (Opnd::V(b), true) = (b, op != IntOp::Sub) { loaded(b) } else { None };
            let Some((x, load)) = loaded(x).or(other) else { continue };
            if self.changes(load, at, mem) || self.changes(var.def_at, at, Mem::Const) {
                continue;
            }
            self.fold(x, load, block, var.def_at);
            self.fold(v, var.def_at, block, at);
        }
    }

    /// Finds loads whose only reader comes soon and can read the memory itself.
    fn fold_loads(&mut self, f: &Fun) {
        for i in 0..self.loads.len() {
            let LoadAt { v, at, block, kind, mem } = self.loads[i];
            let var = self.vars[v.0 as usize];
            let user = var.use_at;
            let end = self.first[block as usize] + f.blocks[block as usize].insts.len() as u32;
            if var.defs != 1 || var.uses != 1 || var.fold != 0 || user <= at || user > end.min(at + FAR) {
                continue;
            }
            let fit = |op: &u32| op & NUMBER == v.0 && fits(kind, op & FOLD);
            if self.info[user as usize] & (FOLDED | LOADS) == FOLDED
                || !self.ops(user).iter().any(fit)
                || self.changes(at, user, mem)
            {
                continue;
            }
            self.fold(v, at, block, user);
        }
    }
}

struct Scan<'a> {
    ra: &'a mut Ra,
    f: &'a Fun,
    block: u32,
    /// Place of the block in the order, from 1.
    serial: u32,
    freq: u32,
}

impl Scan<'_> {
    fn read(&mut self, v: V, flags: u32) {
        let ra = &mut *self.ra;
        let seg = ra.segs.len() as u32;
        let var = &mut ra.vars[v.0 as usize];
        var.uses += 1;
        var.use_at = ra.info.len() as u32;
        if var.def_seg != seg && var.use_seg != seg {
            var.use_seg = seg;
            ra.events.push((v.0, seg << 1));
        }
        if var.def_block != self.serial && var.global == 0 {
            ra.globals.push(v);
            var.global = ra.globals.len() as u32;
        }
        ra.ops.push(v.0 | flags);
    }

    fn write(&mut self, v: V) {
        let ra = &mut *self.ra;
        let seg = ra.segs.len() as u32;
        let var = &mut ra.vars[v.0 as usize];
        var.defs += 1;
        var.def_at = ra.info.len() as u32;
        var.def_block = self.serial;
        if var.def_seg != seg {
            var.def_seg = seg;
            ra.events.push((v.0, seg << 1 | 1));
        }
        ra.ops.push(v.0 | DEF);
    }

    fn opnd(&mut self, o: &Opnd, flags: u32) {
        if let Opnd::V(v) = o {
            self.read(*v, flags);
        }
    }

    fn addr(&mut self, a: &Addr) {
        if let Base::V(v) = a.base {
            self.read(v, ADDRESS);
        }
        if let Some((v, _)) = a.index {
            self.read(v, ADDRESS);
        }
    }

    fn class(&self, v: V) -> Class {
        self.f.regs[v.0 as usize]
    }

    /// Notes a jump from the current block. Returns the block where it ends.
    fn goes_to(&mut self, t: B) -> u32 {
        let t = self.ra.forward[t.0 as usize];
        self.ra.loops |= self.ra.first[t as usize] <= self.ra.first[self.block as usize];
        t
    }

    fn one_hint(&mut self, v: V, to: u32, weight: u32) {
        let ra = &mut *self.ra;
        let life = &mut ra.lives[v.0 as usize];
        let n = ra.hints.len() as u32;
        if life.hint == NIL {
            life.last_hint = n;
        }
        ra.hints.push(Hint { next: life.hint, to, weight });
        life.hint = n;
    }

    /// It is good when both have the same register.
    fn same(&mut self, a: V, b: V, weight: u32) {
        if a != b {
            self.one_hint(a, b.0, weight * self.freq);
            self.one_hint(b, a.0, weight * self.freq);
        }
    }

    /// It is good when `v` has this register.
    fn real(&mut self, v: V, r: u8, weight: u32) {
        let r = if self.class(v) == Class::Int { r } else { 16 + r };
        self.one_hint(v, REAL | r as u32, weight * self.freq);
    }

    /// Hints for values that are passed in fixed registers; calls `f` for each one.
    fn passed(&mut self, vs: impl Iterator<Item = V>, ints: &[u8]) {
        let (mut i, mut x) = (0, 0);
        for v in vs {
            if self.class(v) == Class::Int {
                if let Some(r) = ints.get(i) {
                    self.real(v, *r, COPY);
                }
                i += 1;
            } else {
                if x < FLOAT_ARGS {
                    self.real(v, x as u8, COPY);
                }
                x += 1;
            }
        }
    }

    fn params(&mut self) {
        self.ra.ops_at.push(0);
        let f = self.f;
        f.params.iter().for_each(|v| self.write(*v));
        self.passed(f.params.iter().copied(), &INT_ARGS);
        self.ra.info.push(0);
    }

    fn constant(&mut self, d: V, c: Const) {
        self.ra.consts.push((d, c));
    }

    fn cmp(&mut self, c: &Cmp) {
        match c {
            Cmp::Int { w, a, b, .. } | Cmp::Test { w, a, b, .. } => {
                if let Cmp::Int { cc: Cc::Eq | Cc::Ne, b: Opnd::I(0), .. } = c {
                    self.ra.tests.push((*a, self.ra.info.len() as u32, self.block));
                }
                let any = MEM | IMM | fold_int(*w);
                self.read(*a, any);
                self.opnd(b, any);
            }
            Cmp::Mem { a, b, .. } => {
                self.addr(a);
                self.opnd(b, IMM);
            }
            Cmp::Float { cc, w, a, b } => {
                let any = MEM | fold_float(*w);
                // "Less" is tested with exchanged operands, and only the second one can be in memory.
                let (x, y) = match cc {
                    Fcc::Eq | Fcc::Ne => (any, any),
                    Fcc::Lt | Fcc::Le | Fcc::Nlt | Fcc::Nle => (any, 0),
                    Fcc::Gt | Fcc::Ge | Fcc::Ngt | Fcc::Nge => (0, any),
                };
                self.read(*a, x);
                self.read(*b, y);
            }
        }
    }

    /// Returns the number of arguments on the stack.
    fn call(&mut self, c: &Call) -> u32 {
        match &c.to {
            Callee::Sym(_) => {}
            Callee::V(v) => self.read(*v, MEM),
            Callee::Mem(a) => self.addr(a),
        }
        for a in &c.args {
            match a {
                Arg::V(v) => self.read(*v, MEM | IMM | ANY),
                Arg::Int(_) => {}
                Arg::Lea(a) => self.addr(a),
            }
        }
        // Constants and addresses take a register too, so the numbers of the arguments count all of them.
        let (mut i, mut x) = (0, 0);
        for a in &c.args {
            match a {
                Arg::V(v) if self.class(*v) == Class::Float => {
                    if x < FLOAT_ARGS {
                        self.real(*v, x as u8, COPY);
                    }
                    x += 1;
                }
                a => {
                    if let (Arg::V(v), Some(r)) = (a, INT_ARGS.get(i)) {
                        self.real(*v, *r, COPY);
                    }
                    i += 1;
                }
            }
        }
        (i.saturating_sub(INT_ARGS.len()) + x.saturating_sub(FLOAT_ARGS)) as u32
    }

    /// Notes what the instruction reads, then what it writes. Returns its `info`.
    fn inst(&mut self, inst: &Inst) -> u16 {
        use Inst::*;
        match inst {
            Int { d, v } => {
                self.write(*d);
                self.constant(*d, Const::Int(*v));
                PURE
            }
            Float { d, v, w } => {
                self.write(*d);
                let bits = if *w == F::F32 { (*v as f32).to_bits() as u64 } else { v.to_bits() };
                self.constant(*d, Const::Float(bits, *w));
                PURE
            }
            Mov { d, s } => {
                self.read(*s, MEM | IMM);
                self.write(*d);
                self.ra.moves.push((*d, *s, self.freq));
                self.same(*d, *s, COPY);
                PURE
            }
            Lea { d, a } => {
                self.addr(a);
                self.write(*d);
                match a {
                    Addr { base: Base::V(_), .. } | Addr { index: Some(_), .. } => {}
                    Addr { base: Base::None, .. } => self.constant(*d, Const::Int(a.disp as i64)),
                    a => self.constant(*d, Const::Addr(*a)),
                }
                PURE
            }
            Load { d, k, a, mem } => {
                let at = self.ra.info.len() as u32;
                self.ra.loads.push(LoadAt { v: *d, at, block: self.block, kind: *k, mem: *mem });
                self.addr(a);
                self.write(*d);
                PURE
            }
            Store { a, s, mem, .. } => {
                if let Opnd::V(v) = s {
                    self.ra.stores.push((*v, self.ra.info.len() as u32, self.block));
                }
                self.addr(a);
                self.opnd(s, IMM);
                STORES | (*mem as u16) << CLASS_SHIFT
            }
            Bin { op, w, d, a, b } => self.bin(*op, *w, *d, *a, b),
            MulHigh { d, a, b, .. } => {
                self.read(*a, MEM | ALL64);
                self.read(*b, MEM | ALL64);
                self.write(*d);
                self.real(*a, RAX, COPY);
                self.real(*b, RAX, COPY);
                self.real(*d, RDX, COPY);
                PURE | FIXED
            }
            Neg { d, a, .. } | Not { d, a, .. } => {
                self.read(*a, MEM);
                self.write(*d);
                self.same(*d, *a, COPY);
                PURE
            }
            Ext { k, d, a } => {
                let fold = match k.size() {
                    1 => LOW8,
                    2 => LOW16,
                    4 => LOW32,
                    _ => ALL64,
                };
                self.read(*a, MEM | fold);
                self.write(*d);
                // No copy is saved, but one register is enough.
                self.same(*d, *a, 1);
                PURE
            }
            Set { d, c } => {
                self.cmp(c);
                self.write(*d);
                PURE
            }
            Select { d, c, a, b } => {
                self.cmp(c);
                self.read(*a, MEM);
                self.read(*b, MEM);
                self.write(*d);
                self.same(*d, *a, COPY);
                self.same(*d, *b, COPY);
                PURE
            }
            FloatBin { op, w, d, a, b } => {
                let any = MEM | fold_float(*w);
                if matches!(op, FloatOp::Add | FloatOp::Mul) {
                    self.read(*a, any);
                    self.read(*b, any);
                    self.same(*d, *b, COPY);
                } else {
                    self.read(*a, MEM);
                    self.read(*b, any | (LATE * (a != b) as u32));
                }
                self.write(*d);
                self.same(*d, *a, COPY);
                PURE
            }
            FloatFn { op, w, d, a } => {
                let bits_only = matches!(op, mir::FloatFn::Neg | mir::FloatFn::Abs);
                let fold = if bits_only { 0 } else { fold_float(*w) };
                self.read(*a, MEM | fold);
                self.write(*d);
                self.same(*d, *a, COPY);
                PURE
            }
            IntToFloat { signed, d, a, .. } => {
                self.read(*a, if *signed { MEM | ALL64 } else { 0 });
                self.write(*d);
                PURE
            }
            FloatToFloat { to, d, a } => {
                self.read(*a, MEM | fold_float(if *to == F::F64 { F::F32 } else { F::F64 }));
                self.write(*d);
                self.same(*d, *a, 1);
                PURE
            }
            FloatToInt { d, a, .. } => {
                self.read(*a, 0);
                self.write(*d);
                PURE
            }
            Bits { d, a } => {
                self.read(*a, MEM | AS_F64);
                self.write(*d);
                PURE
            }
            Div { op, d, a, b, .. } => {
                self.read(*a, MEM);
                self.read(*b, MEM | LATE);
                self.write(*d);
                self.real(*a, RAX, COPY);
                self.real(*d, if *op == DivOp::Floor { RAX } else { RDX }, COPY);
                FIXED
            }
            Shift { d, a, n, .. } => {
                self.read(*a, MEM);
                self.read(*n, MEM);
                self.write(*d);
                self.count(*n);
                self.same(*d, *a, COPY);
                COUNT
            }
            Index { d, i, len, .. } => {
                self.read(*i, IMM);
                self.addr(len);
                self.write(*d);
                self.same(*d, *i, COPY);
                0
            }
            Check { c, .. } => {
                self.cmp(c);
                0
            }
            Retain { p, .. } | Release { p, .. } | Free { p, .. } => {
                self.read(*p, 0);
                BARRIER
            }
            Alloc { d, .. } => {
                self.write(*d);
                BARRIER
            }
            Exit { c, to } => {
                self.cmp(c);
                self.ra.segs.last_mut().unwrap().exit = self.goes_to(*to);
                self.ra.segs.push(Seg { exit: NOWHERE });
                EXIT
            }
            Call(c) => {
                let stack = self.call(c);
                c.rets.iter().for_each(|v| self.write(*v));
                self.passed(c.rets.iter().copied(), &INT_RETS);
                if c.cold {
                    return BARRIER | LOADS;
                }
                if !self.f.blocks[self.block as usize].cold {
                    let at = self.ra.info.len() as u32;
                    self.ra.calls.push(HotCall { at, stack });
                }
                BARRIER | LOADS | CALL
            }
        }
    }

    /// A count of a shift that should be in rcx. The life of the register notes it, because there it does not disturb.
    fn count(&mut self, n: V) {
        self.real(n, RCX, COPY);
        let life = &mut self.ra.lives[n.0 as usize];
        life.shifts = life.shifts.wrapping_sub(self.freq as u64);
    }

    fn bin(&mut self, op: IntOp, w: W, d: V, a: V, b: &Opnd) -> u16 {
        let any = MEM | IMM | fold_int(w);
        let Opnd::V(n) = *b else {
            self.read(a, if op == IntOp::Mul { any } else { MEM | IMM });
            self.write(d);
            self.same(d, a, COPY);
            return PURE;
        };
        let mut info = PURE;
        match op {
            IntOp::Add | IntOp::Mul | IntOp::And | IntOp::Or | IntOp::Xor => {
                self.read(a, any);
                self.read(n, any);
                self.same(d, n, COPY);
            }
            IntOp::Sub => {
                self.read(a, MEM | IMM);
                self.read(n, any | (LATE * (a != n) as u32));
            }
            IntOp::Shl | IntOp::Shr | IntOp::Sar => {
                self.read(a, MEM | IMM);
                self.read(n, MEM | IMM);
                self.count(n);
                info |= COUNT;
            }
        }
        self.write(d);
        self.same(d, a, COPY);
        info
    }

    /// The same for the end of a block.
    fn term(&mut self, t: &Term) -> u16 {
        match t {
            Term::Jump(_) | Term::Never => {}
            Term::If { c, .. } => self.cmp(c),
            Term::Ret(vs) => {
                vs.iter().for_each(|v| self.read(*v, MEM | IMM | ANY));
                self.passed(vs.iter().copied(), &INT_RETS);
                return LOADS;
            }
            Term::TailCall(c) => {
                self.call(c);
                self.ra.tail_call = true;
                return LOADS;
            }
        }
        0
    }
}
