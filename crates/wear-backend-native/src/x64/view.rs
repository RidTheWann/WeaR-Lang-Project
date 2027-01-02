//! Positions of elements without a copy of the index.
//!
//! The result of an `Index` is the index itself, unless that counts from the end. So on the usual way the next
//! instructions read the register of the index, and the result is never written. The rare path has the right value in
//! the register that the allocator has chosen, and its own copy of these instructions. Then it goes back behind them.

use super::cold::Slow;
use super::*;

pub struct View {
    d: V,
    /// Where the allocator has put the result.
    own: Reg,
    /// The register of the index.
    seen: Reg,
    block: u32,
    /// The instruction itself, and the last one that reads the result.
    at: u32,
    last: u32,
    /// Behind the last one.
    end: Label,
    /// The one that contains this one.
    outer: Option<usize>,
}

/// Copies contain at most so many instructions.
const LONG: u32 = 8;
/// So many views can hold at the same time.
const DEEP: usize = 3;

impl Enc<'_> {
    /// Writes an `Index` without a copy, if that is possible and the instruction runs often.
    pub fn look(&mut self, block: u32, d: V, i: V, len: &Addr, loc: u32) -> bool {
        let Some(last) = self.can_look(block, d, i) else { return false };
        let (own, seen) = (self.reg(d).unwrap(), self.reg(i).unwrap());
        let (slow, end) = (self.a.label(), self.a.label());
        let m = self.addr_with(len, R10);
        self.a.alu(Alu::Cmp, W::W64, seen, &Rm::M(m));
        self.a.jcc(C::Ae, slow);
        let view = Some(self.views.len());
        self.views.push(View { d, own, seen, block, at: self.at, last, end, outer: self.view });
        self.view = view;
        self.ra.set_loc(d, Loc::Reg(seen));
        self.stub(slow, end, Slow::Index { to: own, i: seen, len: m, loc, view });
        true
    }

    /// The last instruction that reads the result, when the register of the index keeps its value until then.
    fn can_look(&self, block: u32, d: V, i: V) -> Option<u32> {
        let b = &self.f.blocks[block as usize];
        let (own, seen) = (self.reg(d)?, self.reg(i)?);
        if own == seen || b.depth == 0 || b.cold {
            return None;
        }
        let last = self.ra.last_read(d)?;
        let outer = self.view.map(|n| &self.views[n]);
        if last - self.at > LONG || outer.is_some_and(|o| o.last < last) || self.depth_of_views() == DEEP {
            return None;
        }
        let first = self.ra.first[block as usize];
        let keeps = |n: u32| match b.insts.get((n - first) as usize) {
            None => matches!(b.term, Term::If { .. }),
            Some(_) if self.ra.is_gone(n) => true,
            Some(i) => {
                let mut same = is_simple(i);
                i.defs(&mut |d| same &= self.f.regs[d.0 as usize] == Class::Float || self.reg(d) != Some(seen));
                same
            }
        };
        (self.at + 1..=last).all(keeps).then_some(last)
    }

    fn depth_of_views(&self) -> usize {
        std::iter::successors(self.view, |n| self.views[*n].outer).count()
    }

    /// Called behind every instruction: the views end whose last reader it was.
    pub fn end_views(&mut self) {
        while let Some(n) = self.view {
            let View { d, own, last, end, outer, .. } = self.views[n];
            if last != self.at {
                break;
            }
            self.ra.set_loc(d, Loc::Reg(own));
            self.a.bind(end);
            self.flags = None;
            self.view = outer;
        }
    }

    /// The rare path: the instructions that read the result, which is where the allocator wanted it. The views around
    /// it still hold. Returns false when the block ended.
    pub fn copy_view(&mut self, n: usize) -> bool {
        let View { block, at, last, outer, .. } = self.views[n];
        let around: Vec<usize> = std::iter::successors(outer, |n| self.views[*n].outer).collect();
        for &n in &around {
            self.ra.set_loc(self.views[n].d, Loc::Reg(self.views[n].seen));
        }
        let f = self.f;
        let b = &f.blocks[block as usize];
        let first = self.ra.first[block as usize];
        let mut open = true;
        for n in at + 1..=last {
            self.at = n;
            match b.insts.get((n - first) as usize) {
                None => {
                    self.term(&b.term, None);
                    open = false;
                }
                Some(_) if self.ra.is_gone(n) => {}
                Some(i) => self.inst(i),
            }
        }
        for &n in &around {
            self.ra.set_loc(self.views[n].d, Loc::Reg(self.views[n].own));
        }
        open
    }
}

/// Neither calls something nor needs certain registers. Another `Index` is written in the usual way.
fn is_simple(i: &Inst) -> bool {
    use Inst::*;
    match i {
        Bin { op: IntOp::Shl | IntOp::Shr | IntOp::Sar, b: Opnd::V(_), .. } => false,
        IntToFloat { signed, .. } => *signed,
        Int { .. } | Float { .. } | Mov { .. } | Lea { .. } | Load { .. } | Store { .. } | Bin { .. } => true,
        Neg { .. } | Not { .. } | Ext { .. } | Set { .. } | Select { .. } | Bits { .. } | Index { .. } => true,
        FloatBin { .. } | FloatFn { .. } | FloatToFloat { .. } => true,
        _ => false,
    }
}
