//! Checks that MIR is valid: everything that the register allocator and the encoder take for granted.
//!
//! The lowering is tested with it, and so are the random programs that test the encoder. Mistakes that only show when
//! the code runs, like values that are not extended, are not found here.

use crate::mir::*;

/// Describes the first mistake in a function.
pub fn check(f: &Fun) -> Result<(), String> {
    let c = Checker { f };
    c.header().map_err(|e| format!("{}: {e}", f.name))?;
    for (n, b) in f.blocks.iter().enumerate() {
        for i in &b.insts {
            c.inst(i).map_err(|e| format!("{}, b{n}: {e} in {i:?}", f.name))?;
        }
        c.term(&b.term).map_err(|e| format!("{}, b{n}: {e} in {:?}", f.name, b.term))?;
    }
    c.values()
}

struct Checker<'a> {
    f: &'a Fun,
}

type Checked = Result<(), String>;

fn ensure(ok: bool, why: &str) -> Checked {
    if ok { Ok(()) } else { Err(why.to_string()) }
}

/// Number of integers and of floats.
fn count(classes: impl Iterator<Item = Class>) -> (usize, usize) {
    let (mut ints, mut floats) = (0, 0);
    classes.for_each(|c| if c == Class::Int { ints += 1 } else { floats += 1 });
    (ints, floats)
}

impl Checker<'_> {
    fn header(&self) -> Checked {
        ensure(!self.f.blocks.is_empty(), "no blocks")?;
        for (n, v) in self.f.params.iter().enumerate() {
            self.class(*v)?;
            ensure(!self.f.params[..n].contains(v), "the same register twice in the parameters")?;
        }
        for s in &self.f.slots {
            ensure(s.align == 8 || s.align == 16, "slot with a strange alignment")?;
            ensure(s.size < 1 << 30, "slot without end")?;
        }
        Ok(())
    }

    fn class(&self, v: V) -> Result<Class, String> {
        self.f.regs.get(v.0 as usize).copied().ok_or_else(|| format!("{v:?} does not exist"))
    }

    fn is(&self, v: V, class: Class) -> Checked {
        if self.class(v)? == class { Ok(()) } else { Err(format!("{v:?} is no {class:?}")) }
    }

    fn ints(&self, vs: &[V]) -> Checked {
        vs.iter().try_for_each(|v| self.is(*v, Class::Int))
    }

    fn floats(&self, vs: &[V]) -> Checked {
        vs.iter().try_for_each(|v| self.is(*v, Class::Float))
    }

    fn opnd(&self, o: Opnd) -> Checked {
        match o {
            Opnd::V(v) => self.is(v, Class::Int),
            Opnd::I(_) => Ok(()),
        }
    }

    /// An address with `size` bytes behind it.
    fn addr(&self, a: &Addr, size: u32) -> Checked {
        if let Some((v, scale)) = a.index {
            self.is(v, Class::Int)?;
            ensure(matches!(scale, 1 | 2 | 4 | 8), "strange scale")?;
        }
        match a.base {
            Base::V(v) => self.is(v, Class::Int),
            Base::Slot(s) => {
                let Some(s) = self.f.slots.get(s.0 as usize) else { return Err(format!("{s:?} does not exist")) };
                let inside = a.disp >= 0 && a.disp as u32 + size <= s.size;
                ensure(inside || a.index.is_some(), "place outside of the slot")
            }
            Base::None | Base::Sym(_) => Ok(()),
        }
    }

    fn target(&self, b: B) -> Checked {
        ensure((b.0 as usize) < self.f.blocks.len(), "way to a block that does not exist")
    }

    fn cmp(&self, c: &Cmp) -> Checked {
        match c {
            Cmp::Int { a, b, .. } | Cmp::Test { a, b, .. } => {
                self.is(*a, Class::Int)?;
                self.opnd(*b)
            }
            Cmp::Mem { k, a, b, .. } => {
                self.addr(a, k.size())?;
                self.opnd(*b)?;
                ensure(matches!(k, Kind::U8 | Kind::I32 | Kind::U32 | Kind::I64), "comparison with a strange kind")
            }
            Cmp::Float { a, b, .. } => self.floats(&[*a, *b]),
        }
    }

    fn inst(&self, i: &Inst) -> Checked {
        use Inst::*;
        match i {
            Int { d, .. } => self.ints(&[*d]),
            Float { d, .. } => self.floats(&[*d]),
            Mov { d, s } => self.is(*s, self.class(*d)?),
            Lea { d, a } => {
                self.addr(a, 0)?;
                self.ints(&[*d])
            }
            Load { d, k, a, .. } => {
                self.addr(a, k.size())?;
                self.is(*d, k.class())
            }
            Store { k, a, s, .. } => {
                self.addr(a, k.size())?;
                match s {
                    Opnd::V(v) => self.is(*v, k.class()),
                    Opnd::I(_) => ensure(k.class() == Class::Int, "integer stored as a float"),
                }
            }
            Bin { op, w, d, a, b } => {
                self.ints(&[*d, *a])?;
                self.opnd(*b)?;
                if let (IntOp::Shl | IntOp::Shr | IntOp::Sar, Opnd::I(n)) = (op, b) {
                    ensure((0..if *w == W::W64 { 64 } else { 32 }).contains(n), "shift by more than the width")?;
                }
                Ok(())
            }
            MulHigh { d, a, b, .. } | Div { d, a, b, .. } => self.ints(&[*d, *a, *b]),
            Neg { d, a, .. } | Not { d, a, .. } => self.ints(&[*d, *a]),
            Ext { k, d, a } => {
                ensure(k.class() == Class::Int, "extension to a float")?;
                self.ints(&[*d, *a])
            }
            Set { d, c } => {
                self.cmp(c)?;
                self.ints(&[*d])
            }
            Select { d, c, a, b } => {
                self.cmp(c)?;
                let class = self.class(*d)?;
                self.is(*a, class)?;
                self.is(*b, class)
            }
            FloatBin { d, a, b, .. } => self.floats(&[*d, *a, *b]),
            FloatFn { d, a, .. } | FloatToFloat { d, a, .. } => self.floats(&[*d, *a]),
            IntToFloat { d, a, .. } => {
                self.floats(&[*d])?;
                self.ints(&[*a])
            }
            FloatToInt { d, a, .. } | Bits { d, a } => {
                self.ints(&[*d])?;
                self.floats(&[*a])
            }
            Shift { d, a, n, .. } => self.ints(&[*d, *a, *n]),
            Index { d, i, len, .. } => {
                self.addr(len, 8)?;
                self.ints(&[*d, *i])
            }
            Check { c, .. } => self.cmp(c),
            Retain { p, .. } | Release { p, .. } => self.ints(&[*p]),
            Alloc { d: v, size } | Free { p: v, size } => {
                ensure((1..=1024).contains(size), "block without a size class")?;
                self.ints(&[*v])
            }
            Exit { c, to } => {
                self.cmp(c)?;
                self.target(*to)
            }
            Call(c) => {
                self.call(c)?;
                self.results(&c.rets)?;
                let twice = c.rets.iter().enumerate().any(|(n, v)| c.rets[..n].contains(v));
                ensure(!twice, "the same register twice in the results")
            }
        }
    }

    fn results(&self, vs: &[V]) -> Checked {
        let classes: Vec<Class> = vs.iter().map(|v| self.class(*v)).collect::<Result<_, _>>()?;
        let (ints, floats) = count(classes.into_iter());
        ensure(ints <= MAX_INT_RETS && floats <= MAX_FLOAT_RETS, "too many results")
    }

    fn call(&self, c: &Call) -> Checked {
        match &c.to {
            Callee::Sym(s) => ensure(!matches!(s, Sym::Data(_)), "call of data")?,
            Callee::V(v) => self.is(*v, Class::Int)?,
            Callee::Mem(a) => self.addr(a, 8)?,
        }
        c.args.iter().try_for_each(|a| match a {
            Arg::V(v) => self.class(*v).map(|_| ()),
            Arg::Int(_) => Ok(()),
            Arg::Lea(a) => self.addr(a, 0),
        })
    }

    fn term(&self, t: &Term) -> Checked {
        match t {
            Term::Jump(b) => self.target(*b),
            Term::If { c, yes, no } => {
                self.cmp(c)?;
                self.target(*yes)?;
                self.target(*no)
            }
            Term::Ret(vs) => self.results(vs),
            Term::TailCall(c) => {
                self.call(c)?;
                let (ints, floats) = count(c.args.iter().map(|a| match a {
                    Arg::V(v) => self.f.regs[v.0 as usize],
                    _ => Class::Int,
                }));
                ensure(ints <= 6 && floats <= 8, "last call with arguments on the stack")?;
                let local = |a: &Arg| matches!(a, Arg::Lea(Addr { base: Base::Slot(_), .. }));
                ensure(!c.args.iter().any(local), "last call with the address of a slot")
            }
            Term::Never => Ok(()),
        }
    }

    /// Every register has a value where it is read, on all ways to that place.
    fn values(&self) -> Checked {
        let words = self.f.regs.len().div_ceil(64);
        let mut known: Vec<Option<Vec<u64>>> = vec![None; self.f.blocks.len()];
        let mut entry = vec![0; words];
        self.f.params.iter().for_each(|v| entry[v.0 as usize / 64] |= 1 << (v.0 % 64));
        known[0] = Some(entry);
        let mut todo = vec![0];
        while let Some(n) = todo.pop() {
            let block = &self.f.blocks[n];
            let mut now = known[n].clone().unwrap_or_default();
            let mut go = |to: B, now: &[u64]| {
                let to = to.0 as usize;
                let changed = match &mut known[to] {
                    Some(old) => {
                        let less = old.iter().zip(now).any(|(a, b)| a & !b != 0);
                        old.iter_mut().zip(now).for_each(|(a, b)| *a &= b);
                        less
                    }
                    none => {
                        *none = Some(now.to_vec());
                        true
                    }
                };
                if changed {
                    todo.push(to);
                }
            };
            let missing = |now: &[u64], v: V| now[v.0 as usize / 64] >> (v.0 % 64) & 1 == 0;
            let mut wrong = None;
            for i in &block.insts {
                i.uses(&mut |v| if missing(&now, v) { wrong = Some(v) });
                if let Some(v) = wrong {
                    return Err(format!("{}, b{n}: {v:?} may have no value in {i:?}", self.f.name));
                }
                if let Inst::Exit { to, .. } = i {
                    go(*to, &now);
                }
                i.defs(&mut |v| now[v.0 as usize / 64] |= 1 << (v.0 % 64));
            }
            block.term.uses(&mut |v| if missing(&now, v) { wrong = Some(v) });
            if let Some(v) = wrong {
                return Err(format!("{}, b{n}: {v:?} may have no value in {:?}", self.f.name, block.term));
            }
            if block.term == Term::Never && !matches!(block.insts.last(), Some(Inst::Call(_))) {
                return Err(format!("{}, b{n}: the end is reached", self.f.name));
            }
            block.term.targets(&mut |to| go(to, &now));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `v0`, `v1`: integers, `v2`: a float, one slot of 16 bytes.
    fn function(blocks: Vec<(Vec<Inst>, Term)>) -> Fun {
        Fun {
            name: "f".into(),
            params: vec![V(0)],
            regs: vec![Class::Int, Class::Int, Class::Float],
            slots: vec![SlotInfo { size: 16, align: 8 }],
            objects: vec![],
            blocks: blocks.into_iter().map(|(insts, term)| Block { insts, term, cold: false, depth: 0 }).collect(),
        }
    }

    fn wrong(f: &Fun, part: &str) {
        let e = check(f).unwrap_err();
        assert!(e.contains(part), "{e}");
    }

    const ONE: Inst = Inst::Int { d: V(1), v: 1 };

    #[test]
    fn values_on_all_ways() {
        let c = Cmp::Int { cc: Cc::Lt, w: W::W64, a: V(0), b: Opnd::I(3) };
        let branch = Term::If { c, yes: B(1), no: B(2) };
        let add = Inst::Bin { op: IntOp::Add, w: W::W64, d: V(0), a: V(0), b: Opnd::V(V(1)) };
        let end = Term::Ret(vec![V(0)]);
        let mut f = function(vec![
            (vec![], branch.clone()),
            (vec![ONE], Term::Jump(B(3))),
            (vec![], Term::Jump(B(3))),
            (vec![add.clone()], end.clone()),
        ]);
        wrong(&f, "v1 may have no value");
        f.blocks[2].insts.push(ONE);
        check(&f).unwrap();
        // An exit leaves before the value is there.
        f.blocks[2].insts.insert(0, Inst::Exit { c, to: B(3) });
        wrong(&f, "b3: v1 may have no value");
        // A loop that computes it for the next round.
        let f = function(vec![(vec![], Term::Jump(B(1))), (vec![add, ONE], branch), (vec![], end)]);
        wrong(&f, "b1: v1 may have no value");
    }

    #[test]
    fn single_mistakes() {
        let after = |i: Inst| function(vec![(vec![ONE, i], Term::Ret(vec![]))]);
        let (a, b) = (V(0), V(1));
        let load = |a: Addr| Inst::Load { d: V(1), k: Kind::I64, a, mem: Mem::Any };
        check(&after(load(Addr::slot(Slot(0), 8)))).unwrap();
        wrong(&after(load(Addr::slot(Slot(0), 9))), "outside of the slot");
        wrong(&after(load(Addr::slot(Slot(1), 0))), "does not exist");
        wrong(&after(load(Addr { base: Base::V(a), index: Some((b, 3)), disp: 0 })), "scale");
        wrong(&after(Inst::Mov { d: V(2), s: a }), "v0 is no Float");
        wrong(&after(Inst::Mov { d: V(3), s: a }), "v3 does not exist");
        wrong(&after(Inst::Bin { op: IntOp::Shl, w: W::W32, d: b, a, b: Opnd::I(32) }), "shift");
        wrong(&after(Inst::Alloc { d: b, size: 1025 }), "size class");
        wrong(&after(Inst::Store { k: Kind::F64, a: Addr::v(a, 0), s: Opnd::I(0), mem: Mem::Any }), "float");
        let call = |rets| Call { to: Callee::Sym(Sym::Fun(0)), args: vec![Arg::V(a); 7], rets, cold: false };
        check(&after(Inst::Call(Box::new(call(vec![a, b]))))).unwrap();
        wrong(&after(Inst::Call(Box::new(call(vec![a, a])))), "twice");
        wrong(&function(vec![(vec![], Term::TailCall(Box::new(call(vec![]))))]), "on the stack");
        wrong(&function(vec![(vec![], Term::Never)]), "the end is reached");
        wrong(&function(vec![(vec![], Term::Jump(B(1)))]), "does not exist");
        wrong(&function(vec![(vec![], Term::Ret(vec![a; 7]))]), "too many results");
    }
}
