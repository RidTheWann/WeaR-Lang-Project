//! What was computed, loaded, compared or checked already is not done again.
//!
//! One pass over the blocks, each one after all blocks that lead to it. Along the way the pass keeps the newest
//! [`FACTS`] things it knows: that a register holds what lies at an address, that a condition is true ... A fact
//! ends when a register in it is assigned or when the memory it is about may have changed. Where ways meet, those
//! that are true on all of them stay. At the beginning of a loop, those that nothing in the loop ends.

use super::flow::{Flow, NONE};
use super::loops::{effect, Changes};
use super::touch;
use crate::mir::*;

/// Number of facts that are remembered at the same time.
const FACTS: usize = 40;

#[derive(Clone, Copy, PartialEq)]
enum Key {
    /// What lies in memory.
    Load(Kind, Addr),
    /// The checked position of an element.
    Index(V, Addr),
    /// A result that depends on nothing but the operands.
    Plain(u32, V, Opnd),
    Lea(Addr),
    /// The register has the same value as another one.
    Same(V),
    /// The register is 1 if the condition is true and 0 otherwise.
    Flag(V, Cmp),
    Cond(Cmp),
    /// The register is not negative.
    Pos(V),
}

#[derive(Clone, Copy, PartialEq)]
enum Val {
    V(V),
    I(i64),
}

const YES: Val = Val::I(1);

#[derive(Clone, Copy)]
struct Fact {
    key: Key,
    val: Val,
    /// The memory it depends on, see [`touch`].
    touch: u64,
    /// Registers in it.
    regs: [u32; 4],
}

/// Nothing is known about the register ...
const POS: u8 = 1;
/// not negative and far from the largest number, like lengths and positions
const SMALL: u8 = 2;
/// There may be a fact `Same` about it.
const SAME: u8 = 4;
const CONST: u8 = 8;

struct Pass<'a> {
    flow: &'a Flow,
    changes: Changes,
    quiet: bool,
    /// Another name of each register, for both are assigned once.
    alias: Vec<V>,
    /// What is always true of registers that are assigned once.
    always: Vec<u8>,
    number: Vec<i64>,
    /// Registers that hold an address.
    places: Vec<(V, Addr)>,
    place: Vec<u32>,
    now: Vec<Fact>,
    arrived: Vec<Option<Vec<Fact>>>,
    /// `Retain`s in the current block that a `Release` can still take back: register and position.
    open: Vec<(V, usize)>,
    /// Position of the current block in the order.
    at: u32,
}

pub fn run(f: &mut Fun, flow: &Flow, quiet: bool) {
    let n = f.regs.len();
    let mut p = Pass {
        flow,
        changes: Changes::new(f, flow, quiet),
        quiet,
        alias: (0..n as u32).map(V).collect(),
        always: vec![0; n],
        number: vec![0; n],
        places: vec![],
        place: vec![NONE; n],
        now: vec![],
        arrived: (0..f.blocks.len()).map(|_| None).collect(),
        open: vec![],
        at: 0,
    };
    p.arrived[0] = Some(vec![]);
    for (at, &b) in flow.order.iter().enumerate() {
        let Some(facts) = p.arrived[b as usize].take() else { continue };
        p.now = facts;
        p.at = at as u32;
        p.open.clear();
        if flow.preds(b).iter().any(|q| flow.place[*q as usize] >= at as u32) {
            p.begin_loop(f, b);
        }
        p.block(f, b);
    }
}

fn regs(key: &Key, val: Val) -> [u32; 4] {
    let mut out = [NONE; 4];
    let mut n = 0;
    let mut add = |v: V| {
        debug_assert!(n < 4);
        out[n] = v.0;
        n += 1;
    };
    match key {
        Key::Load(_, a) | Key::Lea(a) => a.uses(&mut add),
        Key::Index(v, a) => {
            add(*v);
            a.uses(&mut add);
        }
        Key::Plain(_, a, b) => {
            add(*a);
            b.uses(&mut add);
        }
        Key::Same(v) | Key::Pos(v) => add(*v),
        Key::Flag(v, c) => {
            add(*v);
            c.uses(&mut add);
        }
        Key::Cond(c) => c.uses(&mut add),
    }
    if let Val::V(v) = val {
        add(v);
    }
    out
}

/// The condition in the form in which facts are kept, and whether it is the opposite.
fn usual(mut c: Cmp) -> (Cmp, bool) {
    if let Cmp::Int { cc, w, a, b: Opnd::V(b) } = c {
        if b < a {
            c = Cmp::Int { cc: cc.swap(), w, a: b, b: Opnd::V(a) };
        }
    }
    let opposite = match &c {
        Cmp::Int { cc, .. } | Cmp::Mem { cc, .. } => matches!(cc, Cc::Ne | Cc::Gt | Cc::Ge | Cc::A | Cc::Ae),
        Cmp::Test { zero, .. } => !zero,
        Cmp::Float { cc, .. } => matches!(cc, Fcc::Ne | Fcc::Nlt | Fcc::Nle | Fcc::Ngt | Fcc::Nge),
    };
    (if opposite { c.negate() } else { c }, opposite)
}

impl Pass<'_> {
    fn is_multi(&self, v: V) -> bool {
        self.changes.multi[v.0 as usize] != NONE
    }

    // --------------------------------------------------------------- blocks

    /// Facts go to the block `to`, where they meet those from other ways.
    fn arrive(&mut self, to: B, facts: Vec<Fact>) {
        if self.flow.place[to.0 as usize] <= self.at {
            return;
        }
        match &mut self.arrived[to.0 as usize] {
            Some(old) => old.retain(|o| facts.iter().any(|f| f.key == o.key && f.val == o.val)),
            none => *none = Some(facts),
        }
    }

    /// Keeps what stays true while the loop that begins with the block `b` runs.
    fn begin_loop(&mut self, f: &Fun, b: u32) {
        let l = self.flow.around[b as usize];
        if l == NONE || self.flow.loops[l as usize].head != b {
            self.now.clear();
            return;
        }
        // The condition for another round is true at the beginning of every round.
        let mut again = None;
        for &p in self.flow.preds(b).iter().filter(|p| self.flow.inside(l, **p)) {
            let (mut c, yes) = match f.blocks[p as usize].term {
                Term::If { c, yes, no } if yes.0 == b && no.0 != b => (c, true),
                Term::If { c, yes, no } if no.0 == b && yes.0 != b => (c, false),
                _ => {
                    again = None;
                    break;
                }
            };
            c.each_mut(&mut |v| *v = self.alias[v.0 as usize]);
            let (c, opposite) = usual(c);
            let this = Some((c, yes != opposite));
            if again.is_some() && again != this {
                again = None;
                break;
            }
            again = this;
        }
        let changes = &self.changes;
        let touched = changes.touched[l as usize];
        self.now.retain(|f| {
            if let (Key::Cond(c), Some((d, yes))) = (&f.key, again) {
                if *c == d && f.val == Val::I(yes as i64) {
                    return true;
                }
            }
            if let Key::Pos(v) = f.key {
                return !changes.sets(l, v);
            }
            f.touch & touched == 0 && f.regs.iter().all(|r| *r == NONE || !changes.assigns(l, V(*r)))
        });
    }

    fn block(&mut self, f: &mut Fun, b: u32) {
        let insts = std::mem::take(&mut f.blocks[b as usize].insts);
        let mut out = Vec::with_capacity(insts.len());
        for mut i in insts {
            self.names(&mut i);
            if let Inst::Exit { c, to } = i {
                let c = self.simpler(c);
                match self.decide(&c) {
                    Some(false) => {}
                    Some(true) => {
                        f.blocks[b as usize].term = Term::Jump(to);
                        break;
                    }
                    None => {
                        self.open.clear();
                        // Nothing is gained in front of the end of the program.
                        if f.blocks[to.0 as usize].term == Term::Never {
                            self.arrive(to, vec![]);
                        } else {
                            let mark = self.now.clone();
                            self.assume(&c, true);
                            let now = std::mem::replace(&mut self.now, mark);
                            self.arrive(to, now);
                        }
                        self.assume(&c, false);
                        out.push(Inst::Exit { c, to });
                    }
                }
                continue;
            }
            self.inst(f, i, &mut out);
        }
        out.retain(|i| *i != GONE);
        let mut term = std::mem::replace(&mut f.blocks[b as usize].term, Term::Never);
        term.each_mut(&mut |v| *v = self.name(*v));
        if let Term::If { c: Cmp::Mem { a, .. }, .. } = &mut term {
            *a = self.address(*a);
        }
        match &mut term {
            Term::If { c, yes, no } => {
                let (c2, y, n) = (self.simpler(*c), *yes, *no);
                *c = c2;
                match self.decide(&c2) {
                    Some(true) => term = Term::Jump(y),
                    Some(false) => term = Term::Jump(n),
                    None => {
                        let mark = self.now.clone();
                        self.assume(&c2, true);
                        let now = std::mem::replace(&mut self.now, mark);
                        self.arrive(y, now);
                        self.assume(&c2, false);
                        let now = std::mem::take(&mut self.now);
                        self.arrive(n, now);
                    }
                }
            }
            Term::TailCall(c) => self.arguments(c),
            _ => {}
        }
        if let Term::Jump(t) = term {
            let now = std::mem::take(&mut self.now);
            self.arrive(t, now);
        }
        let block = &mut f.blocks[b as usize];
        block.insts = out;
        block.term = term;
    }

    // ---------------------------------------------------------------- facts

    fn find(&self, key: &Key) -> Option<Val> {
        self.now.iter().rev().find(|f| f.key == *key).map(|f| f.val)
    }

    fn learn(&mut self, key: Key, val: Val, touch: u64) {
        if self.now.len() == FACTS {
            self.now.drain(..FACTS / 4);
        }
        self.now.push(Fact { key, val, touch, regs: regs(&key, val) });
    }

    /// The register gets a new value.
    fn assign(&mut self, d: V) {
        if self.is_multi(d) {
            self.now.retain(|f| !f.regs.contains(&d.0));
            self.open.retain(|(v, _)| *v != d);
        }
    }

    fn changed(&mut self, touched: u64) {
        if touched != 0 {
            self.now.retain(|f| f.touch & touched == 0);
        }
    }

    fn is(&self, v: V, what: u8) -> bool {
        self.always[v.0 as usize] & what != 0
    }

    fn is_pos(&self, v: V) -> bool {
        self.is(v, POS) || self.now.iter().any(|f| f.key == Key::Pos(v))
    }

    fn set_pos(&mut self, v: V, small: bool) {
        if self.is_multi(v) {
            self.learn(Key::Pos(v), YES, 0);
        } else {
            self.always[v.0 as usize] |= if small { POS | SMALL } else { POS };
        }
    }

    fn constant(&self, v: V) -> Option<i64> {
        if self.is(v, CONST) {
            return Some(self.number[v.0 as usize]);
        }
        if self.is(v, SAME) {
            if let Some(Val::I(n)) = self.find(&Key::Same(v)) {
                return Some(n);
            }
        }
        None
    }

    // ----------------------------------------------------------- conditions

    /// The condition is known to be true or false from now on.
    fn assume(&mut self, c: &Cmp, yes: bool) {
        let (c, opposite) = usual(*c);
        let yes = yes != opposite;
        let touch = match &c {
            Cmp::Mem { a, k, mem, .. } => touch::read(*mem, a, *k),
            _ => 0,
        };
        if touch & touch::ANY == 0 {
            self.learn(Key::Cond(c), Val::I(yes as i64), touch);
        }
        if let Cmp::Int { cc, w: W::W64, a, b: Opnd::I(n) } = c {
            match cc {
                Cc::Eq if yes => {
                    self.always[a.0 as usize] |= SAME;
                    self.learn(Key::Same(a), Val::I(n as i64), 0);
                }
                // a >= n, a > n
                Cc::Lt if !yes && n >= 0 => self.learn(Key::Pos(a), YES, 0),
                Cc::Le if !yes && n >= -1 => self.learn(Key::Pos(a), YES, 0),
                _ => {}
            }
        }
    }

    fn decide(&self, c: &Cmp) -> Option<bool> {
        if let Cmp::Int { cc, w, a, b } = *c {
            let b = match b {
                Opnd::I(n) => Some(n as i64),
                Opnd::V(b) => self.constant(b),
            };
            if let (Some(a), Some(b)) = (self.constant(a), b) {
                return Some(compare(cc, w, a, b));
            }
            if let (Some(0), true) = (b, w == W::W64 && self.is_pos(a)) {
                match cc {
                    Cc::Lt => return Some(false),
                    Cc::Ge => return Some(true),
                    _ => {}
                }
            }
        }
        let (c, opposite) = usual(*c);
        match self.find(&Key::Cond(c)) {
            Some(Val::I(yes)) => Some((yes != 0) != opposite),
            _ => None,
        }
    }

    /// Without constants in registers, memory that was read, and bools that come from a condition.
    fn simpler(&self, mut c: Cmp) -> Cmp {
        for _ in 0..4 {
            match c {
                Cmp::Mem { cc, k, a, b, mem } if mem != Mem::Any => {
                    // A narrow value in a register is extended, which the other operand may not be.
                    let same = matches!(cc, Cc::Eq | Cc::Ne) || k == Kind::I64;
                    let Some(Val::V(v)) = self.find(&Key::Load(k, a)).filter(|_| same) else { return self.number_in(c) };
                    c = Cmp::Int { cc, w: if k == Kind::I64 { W::W64 } else { W::W32 }, a: v, b };
                }
                Cmp::Int { cc: cc @ (Cc::Eq | Cc::Ne), a, b: Opnd::I(n @ (0 | 1)), .. } => {
                    let flag = self.now.iter().rev().find_map(|f| match f.key {
                        Key::Flag(v, c) if v == a => Some(c),
                        _ => None,
                    });
                    let Some(inner) = flag else { return c };
                    c = if (cc == Cc::Ne) == (n == 0) { inner } else { inner.negate() };
                }
                _ => {
                    let d = self.number_in(c);
                    if d == c {
                        return c;
                    }
                    c = d;
                }
            }
        }
        c
    }

    fn number_in(&self, c: Cmp) -> Cmp {
        let small = |v: V, w: W| {
            let n = self.constant(v)?;
            if w == W::W32 { Some(n as i32) } else { i32::try_from(n).ok() }
        };
        match c {
            Cmp::Int { cc, w, a, b: Opnd::V(b) } => match (small(a, w), small(b, w)) {
                (_, Some(n)) => Cmp::Int { cc, w, a, b: Opnd::I(n) },
                (Some(n), _) => Cmp::Int { cc: cc.swap(), w, a: b, b: Opnd::I(n) },
                _ => c,
            },
            Cmp::Test { zero, w, a, b: Opnd::V(b) } => match small(b, w) {
                Some(n) => Cmp::Test { zero, w, a, b: Opnd::I(n) },
                _ => c,
            },
            Cmp::Mem { cc, k: Kind::I64, a, b: Opnd::V(b), mem } => match small(b, W::W64) {
                Some(n) => Cmp::Mem { cc, k: Kind::I64, a, b: Opnd::I(n), mem },
                _ => c,
            },
            _ => c,
        }
    }

    /// The element `i` exists in the collection whose length is at `len`.
    fn in_range(&self, i: V, len: &Addr) -> bool {
        // It was checked before, maybe as another number.
        if self.now.iter().any(|f| matches!(f.key, Key::Index(_, l) if l == *len) && f.val == Val::V(i)) {
            return true;
        }
        let n = match self.find(&Key::Load(Kind::I64, *len)) {
            Some(Val::V(n)) => Some(n),
            Some(Val::I(n)) => return self.constant(i).is_some_and(|i| i >= 0 && i < n),
            None => None,
        };
        if let Some(i) = self.constant(i) {
            return i >= 0
                && self.now.iter().any(|f| {
                    let (cc, k) = match f.key {
                        Key::Cond(Cmp::Int { cc, w: W::W64, a, b: Opnd::I(k) }) if Some(a) == n => (cc, k as i64),
                        Key::Cond(Cmp::Mem { cc, k: Kind::I64, a, b: Opnd::I(k), .. }) if a == *len => (cc, k as i64),
                        _ => return false,
                    };
                    match (cc, f.val == YES) {
                        (Cc::Eq, true) | (Cc::Lt, false) => i < k,
                        (Cc::Le, false) => i <= k,
                        (Cc::Eq, false) => i == 0 && k == 0,
                        _ => false,
                    }
                });
        }
        if !self.is_pos(i) {
            return false;
        }
        let below = |c: Cmp| {
            let (c, opposite) = usual(c);
            self.find(&Key::Cond(c)) == Some(Val::I(!opposite as i64))
        };
        n.is_some_and(|n| below(Cmp::Int { cc: Cc::Lt, w: W::W64, a: i, b: Opnd::V(n) }))
            || below(Cmp::Mem { cc: Cc::Gt, k: Kind::I64, a: *len, b: Opnd::V(i), mem: Mem::Head })
    }

    // ------------------------------------------------------------ operands

    /// The register that has the value of `v` the longest.
    fn name(&self, v: V) -> V {
        let v = self.alias[v.0 as usize];
        if self.is(v, SAME) && !self.is_multi(v) {
            if let Some(Val::V(s)) = self.find(&Key::Same(v)) {
                return s;
            }
        }
        v
    }

    fn names(&self, i: &mut Inst) {
        i.each_mut(&mut |v, writes| {
            if !writes {
                *v = self.name(*v);
            }
        });
        match i {
            Inst::Lea { a, .. } => *a = self.address(*a),
            Inst::Load { a, mem, .. } | Inst::Store { a, mem, .. } => {
                *a = self.address(*a);
                if let (Base::Slot(_), Mem::Any) = (a.base, *mem) {
                    *mem = Mem::Slot;
                }
            }
            Inst::Index { len, .. } => *len = self.address(*len),
            Inst::Set { c, .. } | Inst::Select { c, .. } | Inst::Check { c, .. } | Inst::Exit { c, .. } => {
                if let Cmp::Mem { a, .. } = c {
                    *a = self.address(*a);
                }
            }
            _ => {}
        }
        match i {
            Inst::Store { k, s: s @ Opnd::V(_), .. } => {
                let Opnd::V(v) = *s else { return };
                match self.constant(v) {
                    Some(n) if k.size() <= 4 => *s = Opnd::I(n as i32),
                    Some(n) if i32::try_from(n).is_ok() => *s = Opnd::I(n as i32),
                    _ => {}
                }
            }
            Inst::Call(c) => self.arguments(c),
            _ => {}
        }
    }

    fn arguments(&self, c: &mut Call) {
        if let Callee::Mem(a) = &mut c.to {
            *a = self.address(*a);
        }
        for a in &mut c.args {
            match a {
                Arg::V(v) => {
                    if let Some(n) = self.constant(*v) {
                        *a = Arg::Int(n);
                    } else if let Some(p) = self.place_of(*v) {
                        *a = Arg::Lea(p);
                    }
                }
                Arg::Lea(p) => *p = self.address(*p),
                Arg::Int(_) => {}
            }
        }
    }

    /// The address in the register, if it is a fixed one.
    fn place_of(&self, v: V) -> Option<Addr> {
        self.places.get(self.place[v.0 as usize] as usize).map(|p| p.1).filter(|p| !matches!(p.base, Base::V(_)))
    }

    fn address(&self, mut a: Addr) -> Addr {
        if let Some((i, scale)) = a.index {
            let moved = self.constant(i).and_then(|n| i32::try_from(n * scale as i64).ok()?.checked_add(a.disp));
            if let Some(disp) = moved {
                a = Addr { index: None, disp, ..a };
            }
        }
        if let Base::V(v) = a.base {
            if let Some((_, p)) = self.places.get(self.place[v.0 as usize] as usize) {
                if let (true, Some(disp)) = (p.index.is_none() || a.index.is_none(), p.disp.checked_add(a.disp)) {
                    a = Addr { base: p.base, index: a.index.or(p.index), disp };
                }
            } else if let Some(n) = self.constant(v) {
                // A constant object.
                if let Some(disp) = i32::try_from(n).ok().filter(|n| *n > 0).and_then(|n| n.checked_add(a.disp)) {
                    a = Addr { base: Base::None, disp, ..a };
                }
            }
        }
        a
    }

    // -------------------------------------------------------- instructions

    /// `d` gets a value that is known.
    fn give(&mut self, f: &Fun, d: V, val: Val, out: &mut Vec<Inst>) {
        match val {
            Val::V(s) if s == d => {}
            Val::V(s) if !self.is_multi(d) && !self.is_multi(s) => {
                self.alias[d.0 as usize] = s;
            }
            Val::V(s) => {
                let pos = self.is_pos(s);
                self.assign(d);
                out.push(Inst::Mov { d, s });
                if !self.is_multi(d) {
                    self.always[d.0 as usize] |= SAME;
                    self.learn(Key::Same(d), val, 0);
                }
                if pos {
                    self.set_pos(d, false);
                }
            }
            Val::I(v) => {
                debug_assert!(f.regs[d.0 as usize] == Class::Int);
                self.assign(d);
                out.push(Inst::Int { d, v });
                if self.is_multi(d) {
                    self.always[d.0 as usize] |= SAME;
                    self.learn(Key::Same(d), val, 0);
                    if v >= 0 {
                        self.learn(Key::Pos(d), YES, 0);
                    }
                } else {
                    self.always[d.0 as usize] |= CONST | if v >= 0 { POS } else { 0 } | if v >= 0 && v < 1 << 40 { SMALL } else { 0 };
                    self.number[d.0 as usize] = v;
                }
            }
        }
    }

    /// A result that is the same whenever the operands are.
    fn plain(&mut self, f: &Fun, key: Key, d: V, i: Inst, out: &mut Vec<Inst>) {
        if let Some(val) = self.find(&key) {
            return self.give(f, d, val, out);
        }
        self.assign(d);
        out.push(i);
        let val = Val::V(d);
        if !regs(&key, Val::I(0)).contains(&d.0) {
            self.learn(key, val, 0);
        }
    }

    fn inst(&mut self, f: &Fun, i: Inst, out: &mut Vec<Inst>) {
        const NO: Opnd = Opnd::I(0);
        match i {
            Inst::Int { d, v } => self.give(f, d, Val::I(v), out),
            Inst::Mov { d, s } => {
                let val = match self.constant(s) {
                    Some(n) if f.regs[d.0 as usize] == Class::Int => Val::I(n),
                    _ => Val::V(s),
                };
                self.give(f, d, val, out)
            }
            Inst::Lea { d, a } => {
                match a {
                    Addr { base: Base::V(v), index: None, disp: 0 } => return self.give(f, d, Val::V(v), out),
                    Addr { base: Base::None, index: None, disp } => return self.give(f, d, Val::I(disp as i64), out),
                    _ => {}
                }
                let mut fixed = !self.is_multi(d);
                a.uses(&mut |v| fixed &= !self.is_multi(v));
                if fixed {
                    self.place[d.0 as usize] = self.places.len() as u32;
                    self.places.push((d, a));
                }
                self.plain(f, Key::Lea(a), d, i, out)
            }
            Inst::Load { d, k, a, mem } => {
                let key = Key::Load(k, a);
                if let Some(val) = self.find(&key) {
                    return self.give(f, d, val, out);
                }
                self.assign(d);
                out.push(i);
                let mut own = false;
                a.uses(&mut |v| own |= v == d);
                let touch = touch::read(mem, &a, k);
                if !own && mem != Mem::Any {
                    self.learn(key, Val::V(d), touch);
                }
                if mem == Mem::Head || matches!(k, Kind::U8 | Kind::U16 | Kind::U32) {
                    self.set_pos(d, true);
                }
            }
            Inst::Store { k, a, s, mem } => {
                let touched = touch::write(mem, &a, k, &s);
                // Other places in the same object stay.
                self.now.retain(|f| {
                    f.touch & touched == 0
                        || matches!(f.key, Key::Load(k2, b) if mem != Mem::Any && f.touch != touch::ANY
                            && a.base == b.base && a.index == b.index
                            && (a.disp as i64 >= b.disp as i64 + k2.size() as i64
                                || b.disp as i64 >= a.disp as i64 + k.size() as i64))
                });
                out.push(i);
                let val = match s {
                    Opnd::V(v) if matches!(k, Kind::I64 | Kind::F64 | Kind::F32) => Val::V(v),
                    Opnd::I(n) if k.class() == Class::Int => Val::I(extended(k, n as i64)),
                    _ => return,
                };
                if mem != Mem::Any {
                    self.learn(Key::Load(k, a), val, touched & !touch::ANY);
                }
            }
            Inst::Bin { op, w, d, a, b } => self.bin(f, op, w, d, a, b, out),
            Inst::MulHigh { signed, d, a, b } => self.plain(f, Key::Plain(0x100 | signed as u32, a, Opnd::V(b)), d, i, out),
            Inst::Neg { w, d, a } => self.plain(f, Key::Plain(0x200 | w as u32, a, NO), d, i, out),
            Inst::Not { w, d, a } => self.plain(f, Key::Plain(0x210 | w as u32, a, NO), d, i, out),
            Inst::Ext { k, d, a } => {
                if let Some(n) = self.constant(a) {
                    return self.give(f, d, Val::I(extended(k, n)), out);
                }
                self.plain(f, Key::Plain(0x220 | k as u32, a, NO), d, i, out);
                if matches!(k, Kind::U8 | Kind::U16 | Kind::U32) {
                    self.set_pos(d, true);
                }
            }
            Inst::FloatBin { op, w, d, a, b } => {
                self.plain(f, Key::Plain(0x300 | (op as u32) << 1 | w as u32, a, Opnd::V(b)), d, i, out)
            }
            Inst::FloatFn { op, w, d, a } => self.plain(f, Key::Plain(0x310 | (op as u32) << 1 | w as u32, a, NO), d, i, out),
            Inst::IntToFloat { signed, w, d, a } => {
                if let (Some(n), true, W::W64) = (self.constant(a), signed, W::W64) {
                    self.assign(d);
                    let v = if w == F::F32 { n as f32 as f64 } else { n as f64 };
                    out.push(Inst::Float { d, v, w });
                    return;
                }
                self.plain(f, Key::Plain(0x320 | (signed as u32) << 1 | w as u32, a, NO), d, i, out)
            }
            Inst::FloatToFloat { to, d, a } => self.plain(f, Key::Plain(0x330 | to as u32, a, NO), d, i, out),
            Inst::FloatToInt { k, w, d, a } => self.plain(f, Key::Plain(0x340 | (k as u32) << 1 | w as u32, a, NO), d, i, out),
            Inst::Bits { d, a } => self.plain(f, Key::Plain(0x360, a, NO), d, i, out),
            Inst::Div { op, k, d, a, b, .. } => {
                self.plain(f, Key::Plain(0x400 | (op as u32) << 4 | k as u32, a, Opnd::V(b)), d, i, out)
            }
            Inst::Shift { left, k, d, a, n, .. } => {
                self.plain(f, Key::Plain(0x440 | (left as u32) << 4 | k as u32, a, Opnd::V(n)), d, i, out)
            }
            Inst::Set { d, c } => {
                let c = self.simpler(c);
                if let Some(yes) = self.decide(&c) {
                    return self.give(f, d, Val::I(yes as i64), out);
                }
                self.assign(d);
                out.push(Inst::Set { d, c });
                let mut own = false;
                c.uses(&mut |v| own |= v == d);
                // Whoever asks for the bool may look at the memory again, so it ends before the object can.
                let (any, touch) = match &c {
                    Cmp::Mem { mem, a, k, .. } => (*mem == Mem::Any, touch::ANY | touch::read(*mem, a, *k)),
                    _ => (false, 0),
                };
                if !own && !any {
                    self.learn(Key::Flag(d, c), YES, touch);
                }
                self.set_pos(d, true);
            }
            Inst::Select { d, c, a, b } => {
                let c = self.simpler(c);
                match self.decide(&c) {
                    Some(yes) => self.inst(f, Inst::Mov { d, s: if yes { a } else { b } }, out),
                    None => {
                        self.assign(d);
                        out.push(Inst::Select { d, c, a, b });
                    }
                }
            }
            Inst::Check { c, panic } => {
                let c = self.simpler(c);
                if self.decide(&c) != Some(false) {
                    out.push(Inst::Check { c, panic });
                    self.assume(&c, false);
                }
            }
            Inst::Index { d, i: at, len, .. } => {
                if let Some(val) = self.find(&Key::Index(at, len)) {
                    return self.give(f, d, val, out);
                }
                if self.in_range(at, &len) {
                    let val = self.constant(at).map_or(Val::V(at), Val::I);
                    return self.give(f, d, val, out);
                }
                self.assign(d);
                out.push(i);
                let mut own = at == d;
                len.uses(&mut |v| own |= v == d);
                if !own {
                    self.learn(Key::Index(at, len), Val::V(d), touch::read(Mem::Head, &len, Kind::I64));
                }
                self.set_pos(d, true);
            }
            Inst::Retain { p, null, .. } => {
                // Constants live for ever.
                if self.constant(p).is_some() {
                    return;
                }
                self.changed(touch::ANY);
                self.open.push((p, out.len()));
                let null = null && !self.is_object(p);
                out.push(match i {
                    Inst::Retain { p, fixed, .. } => Inst::Retain { p, null, fixed },
                    _ => unreachable!(),
                });
            }
            Inst::Release { p, null, fixed, drop } => {
                if self.constant(p).is_some() {
                    return;
                }
                if let Some(at) = self.open.iter().rposition(|o| o.0 == p) {
                    // Nothing could notice in between.
                    out[self.open.remove(at).1] = GONE;
                    return;
                }
                self.open.clear();
                self.changed(effect(&i, self.quiet));
                let null = null && !self.is_object(p);
                out.push(Inst::Release { p, null, fixed, drop });
            }
            Inst::Alloc { d, .. } | Inst::Float { d, .. } => {
                self.assign(d);
                out.push(i);
            }
            Inst::Free { .. } => out.push(i),
            Inst::Call(c) => {
                if !touch::keeps_counts(&c) {
                    self.open.clear();
                }
                let i = Inst::Call(c);
                self.changed(effect(&i, self.quiet));
                let Inst::Call(c) = &i else { unreachable!() };
                for d in &c.rets {
                    self.assign(*d);
                }
                out.push(i);
            }
            Inst::Exit { .. } => unreachable!("done by the caller"),
        }
    }

    /// Something in the object is known, so the register is not null.
    fn is_object(&self, p: V) -> bool {
        self.now.iter().any(|f| match f.key {
            Key::Load(_, Addr { base: Base::V(v), .. }) => v == p,
            Key::Cond(Cmp::Int { cc: Cc::Eq, w: W::W64, a, b: Opnd::I(0) }) => a == p && f.val != YES,
            _ => false,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn bin(&mut self, f: &Fun, op: IntOp, w: W, d: V, mut a: V, mut b: Opnd, out: &mut Vec<Inst>) {
        use IntOp::*;
        let fits = |n: i64| if w == W::W32 { Some(n as i32) } else { i32::try_from(n).ok() };
        let mut x = self.constant(a);
        let mut y = match b {
            Opnd::V(v) => self.constant(v),
            Opnd::I(n) => Some(n as i64),
        };
        if let (Some(_), None, Opnd::V(v), Add | Mul | And | Or | Xor) = (x, y, b, op) {
            b = Opnd::V(a);
            a = v;
            (x, y) = (y, x);
        }
        if let (Some(x), Some(y)) = (x, y) {
            return self.give(f, d, Val::I(calculate(op, w, x, y)), out);
        }
        let mut op = op;
        if let Some(n) = y.and_then(fits) {
            b = Opnd::I(n);
            if w == W::W64 {
                match (op, n) {
                    (Add | Sub | Or | Xor | Shl | Shr | Sar, 0) | (Mul, 1) | (And, -1) => {
                        return self.give(f, d, Val::V(a), out);
                    }
                    (Mul | And, 0) => return self.give(f, d, Val::I(0), out),
                    (Sub, n) if n != i32::MIN => (op, b) = (Add, Opnd::I(-n)),
                    (Mul, n) if n > 1 && n.count_ones() == 1 => (op, b) = (Shl, Opnd::I(n.trailing_zeros() as i32)),
                    _ => {}
                }
            }
        }
        if let (Add | Mul | And | Or | Xor, Opnd::V(v)) = (op, b) {
            if v < a {
                (a, b) = (v, Opnd::V(a));
            }
        }
        // What is known about the sign afterwards.
        let pos = match (op, b) {
            _ if w == W::W32 => 2,
            (Add, Opnd::I(n)) if n >= 0 && self.is(a, SMALL) => 2,
            (Add, Opnd::V(v)) if self.is(a, SMALL) && self.is(v, SMALL) => 2,
            // Smaller than another number.
            (Add, Opnd::I(1)) if self.is_pos(a) && self.is_below(a) => 1,
            (Add, Opnd::I(n)) if d == a && (0..=1024).contains(&n) && self.is_pos(a) => 1,
            (And, Opnd::I(n)) if n >= 0 => 2,
            (Shr, Opnd::I(n)) if n > 0 => 1,
            (Shr | Sar, _) if self.is_pos(a) => 1,
            _ => 0,
        };
        let key = Key::Plain((op as u32) << 1 | w as u32, a, b);
        self.plain(f, key, d, Inst::Bin { op, w, d, a, b }, out);
        if pos > 0 && self.alias[d.0 as usize] == d {
            self.set_pos(d, pos == 2);
        }
    }

    /// There is a larger number.
    fn is_below(&self, v: V) -> bool {
        self.now.iter().any(|f| match f.key {
            Key::Cond(Cmp::Int { cc: Cc::Lt, w: W::W64, a, .. }) if a == v => f.val == YES,
            Key::Cond(Cmp::Int { cc: Cc::Le, w: W::W64, b: Opnd::V(b), .. }) if b == v => f.val != YES,
            Key::Cond(Cmp::Mem { cc: Cc::Le, k: Kind::I64, b: Opnd::V(b), .. }) if b == v => f.val != YES,
            _ => false,
        })
    }
}

/// Stands for an instruction that was taken back.
const GONE: Inst = Inst::Free { p: V(NONE), size: 0 };

fn compare(cc: Cc, w: W, a: i64, b: i64) -> bool {
    let (a, b) = if w == W::W32 { (a as i32 as i64, b as i32 as i64) } else { (a, b) };
    let (x, y) = if w == W::W32 { (a as u32 as u64, b as u32 as u64) } else { (a as u64, b as u64) };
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

fn calculate(op: IntOp, w: W, a: i64, b: i64) -> i64 {
    let n = match op {
        IntOp::Add => a.wrapping_add(b),
        IntOp::Sub => a.wrapping_sub(b),
        IntOp::Mul => a.wrapping_mul(b),
        IntOp::And => a & b,
        IntOp::Or => a | b,
        IntOp::Xor => a ^ b,
        IntOp::Shl => a.wrapping_shl(b as u32),
        IntOp::Shr if w == W::W32 => (a as u32).wrapping_shr(b as u32) as i64,
        IntOp::Shr => (a as u64).wrapping_shr(b as u32) as i64,
        IntOp::Sar if w == W::W32 => (a as i32).wrapping_shr(b as u32) as i64,
        IntOp::Sar => a.wrapping_shr(b as u32),
    };
    if w == W::W32 { n as u32 as i64 } else { n }
}

/// The low bits of `n` as a value of the kind.
fn extended(k: Kind, n: i64) -> i64 {
    match k {
        Kind::I8 => n as i8 as i64,
        Kind::I16 => n as i16 as i64,
        Kind::I32 => n as i32 as i64,
        Kind::U8 => n as u8 as i64,
        Kind::U16 => n as u16 as i64,
        Kind::U32 => n as u32 as i64,
        _ => n,
    }
}
