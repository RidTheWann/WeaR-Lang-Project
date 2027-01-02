//! Loops test their condition at the end, and do once in front of them what stays the same.

use super::flow::{Flow, NONE};
use super::touch;
use crate::mir::*;

/// A test of at most this many instructions is written twice.
const TEST: usize = 12;
/// Values that a loop gets from in front of it because of [`hoist`]; more would not find registers.
const VALUES: usize = 12;
/// The same when the loop calls functions, which keep few registers.
const VALUES_WITH_CALLS: usize = 4;

/// Gives every loop a block in front of it, where things can be put that happen once, and a first test. Gives the
/// new order of the blocks.
pub fn prepare(f: &mut Fun, flow: &Flow) -> Vec<B> {
    let old = f.blocks.len();
    // The block in which all uses and definitions of a register are.
    let mut home = vec![NONE; f.regs.len()];
    const MANY: u32 = NONE - 1;
    for (b, block) in f.blocks.iter().enumerate() {
        let mut see = |v: V| {
            let h = &mut home[v.0 as usize];
            *h = if *h == NONE || *h == b as u32 { b as u32 } else { MANY };
        };
        for i in &block.insts {
            i.uses(&mut see);
            i.defs(&mut see);
        }
        block.term.uses(&mut see);
    }
    for p in &f.params {
        home[p.0 as usize] = MANY;
    }
    // New blocks, each with the block behind which it is placed.
    let mut new: Vec<(u32, u32)> = vec![];
    for (l, one) in flow.loops.iter().enumerate() {
        let l = l as u32;
        let mut head = one.head;
        let mut entries: Vec<u32> = flow.preds(head).iter().copied().filter(|p| !flow.inside(l, *p)).collect();
        entries.dedup();
        if entries.is_empty() {
            continue;
        }
        let mut last = NONE;
        for _ in 0..3 {
            let block = &f.blocks[head as usize];
            let Term::If { yes, no, .. } = block.term else { break };
            if block.cold || block.insts.len() > TEST || (head as usize) >= old {
                break;
            }
            let stays = |b: B| (b.0 as usize) < old && flow.inside(l, b.0);
            let next = match (stays(yes), stays(no)) {
                (true, false) => yes.0,
                (false, true) => no.0,
                _ => break,
            };
            // Otherwise the condition is at the end already.
            let mut ends = flow.preds(head).iter().filter(|p| flow.inside(l, **p));
            let first = if last == NONE {
                ends.any(|p| matches!(f.blocks[*p as usize].term, Term::Jump(t) if t.0 == head))
            } else {
                ends.all(|p| *p == last)
            };
            if next == head || !first {
                break;
            }
            let mut copy = block.clone();
            copy.depth = copy.depth.saturating_sub(1);
            let mut names: Vec<(V, V)> = vec![];
            let regs = &mut f.regs;
            let mut rename = |v: &mut V, _: bool| {
                if home[v.0 as usize] == head {
                    *v = match names.iter().find(|(a, _)| a == v) {
                        Some((_, b)) => *b,
                        None => {
                            regs.push(regs[v.0 as usize]);
                            names.push((*v, V(regs.len() as u32 - 1)));
                            V(regs.len() as u32 - 1)
                        }
                    };
                }
            };
            copy.insts.iter_mut().for_each(|i| i.each_mut(&mut rename));
            copy.term.each_mut(&mut |v| rename(v, false));
            let me = f.blocks.len() as u32;
            f.blocks.push(copy);
            replace(f, &entries, head, me);
            new.push((*entries.last().unwrap(), me));
            entries = vec![me];
            last = head;
            head = next;
        }
        let Block { cold, depth, .. } = f.blocks[head as usize];
        let me = f.blocks.len() as u32;
        f.blocks.push(Block { insts: vec![], term: Term::Jump(B(head)), cold, depth: depth.saturating_sub(1) });
        replace(f, &entries, head, me);
        new.push((*entries.last().unwrap(), me));
    }
    let mut next: Vec<u32> = (1..=f.blocks.len() as u32).collect();
    next[old - 1] = NONE;
    for (at, b) in new {
        next[b as usize] = std::mem::replace(&mut next[at as usize], b);
    }
    std::iter::successors(Some(0), |b| Some(next[*b as usize]).filter(|n| *n != NONE)).map(B).collect()
}

/// Jumps from the blocks `from` to `old` go to `new`.
fn replace(f: &mut Fun, from: &[u32], old: u32, new: u32) {
    for &b in from {
        f.blocks[b as usize].retarget(&mut |t| {
            if t.0 == old {
                t.0 = new;
            }
        });
    }
}

/// What the instructions of each loop change, those of the loops in it included.
pub struct Changes {
    /// Registers that are assigned more than once have a number here, the others `NONE`.
    pub multi: Vec<u32>,
    /// Bits of memory, see [`touch`], by loop.
    pub touched: Vec<u64>,
    /// The loop calls functions.
    calls: Vec<bool>,
    words: usize,
    /// Bits of the registers that are assigned in each loop.
    assigned: Vec<u64>,
    /// The same without those that only grow by a small constant.
    jumps: Vec<u64>,
}

/// By how much `i` makes a register grow, if that is all it does.
fn growth(i: &Inst) -> Option<(V, i32)> {
    match i {
        Inst::Bin { op: IntOp::Add, w: W::W64, d, a, b: Opnd::I(c) } if d == a && (0..=1024).contains(c) => Some((*d, *c)),
        _ => None,
    }
}

impl Changes {
    pub fn new(f: &Fun, flow: &Flow, quiet: bool) -> Changes {
        let mut count = vec![0u8; f.regs.len()];
        for p in &f.params {
            count[p.0 as usize] = 1;
        }
        for b in &f.blocks {
            for i in &b.insts {
                i.defs(&mut |v| count[v.0 as usize] = count[v.0 as usize].saturating_add(1));
            }
        }
        let mut n = 0;
        let multi = count.iter().map(|c| if *c > 1 { (n, n += 1).0 } else { NONE }).collect::<Vec<u32>>();
        let words = (n as usize).div_ceil(64);
        let loops = flow.loops.len();
        let mut c = Changes {
            multi,
            touched: vec![0; loops],
            calls: vec![false; loops],
            words,
            assigned: vec![0; loops * words],
            jumps: vec![0; loops * words],
        };
        for (l, one) in flow.loops.iter().enumerate() {
            for &b in &one.blocks {
                let block = &f.blocks[b as usize];
                for i in &block.insts {
                    c.touched[l] |= effect(i, quiet);
                    c.calls[l] |= !block.cold && matches!(i, Inst::Call(c) if !c.cold);
                    let grows = growth(i).is_some();
                    i.defs(&mut |v| {
                        let m = c.multi[v.0 as usize];
                        if m != NONE {
                            c.assigned[l * words + m as usize / 64] |= 1 << (m % 64);
                            if !grows {
                                c.jumps[l * words + m as usize / 64] |= 1 << (m % 64);
                            }
                        }
                    });
                }
            }
        }
        // Inner loops come before the ones around them.
        for (l, one) in flow.loops.iter().enumerate() {
            let o = one.outer as usize;
            if one.outer != NONE {
                c.touched[o] |= c.touched[l];
                c.calls[o] |= c.calls[l];
                for w in 0..words {
                    c.assigned[o * words + w] |= c.assigned[l * words + w];
                    c.jumps[o * words + w] |= c.jumps[l * words + w];
                }
            }
        }
        c
    }

    fn bit(&self, set: &[u64], l: u32, v: V) -> bool {
        let m = self.multi[v.0 as usize];
        m != NONE && set[l as usize * self.words + m as usize / 64] >> (m % 64) & 1 != 0
    }

    /// The register, which is assigned more than once, is assigned in the loop.
    pub fn assigns(&self, l: u32, v: V) -> bool {
        self.bit(&self.assigned, l, v)
    }

    /// It is assigned there, and something else than itself plus a small constant.
    pub fn sets(&self, l: u32, v: V) -> bool {
        self.bit(&self.jumps, l, v)
    }
}

/// What an instruction changes in memory.
pub fn effect(i: &Inst, quiet: bool) -> u64 {
    match i {
        Inst::Store { k, a, s, mem } => touch::write(*mem, a, *k, s),
        Inst::Retain { .. } => touch::ANY,
        Inst::Release { .. } => if quiet { touch::ANY } else { touch::ALL },
        Inst::Call(c) => {
            let slots = c.args.iter().any(|a| matches!(a, Arg::Lea(Addr { base: Base::Slot(_), .. })));
            touch::call(c) | if slots { touch::SLOT } else { 0 }
        }
        _ => 0,
    }
}

/// Moves what stays the same in a loop in front of it.
pub fn hoist(f: &mut Fun, flow: &Flow, quiet: bool) {
    let changes = Changes::new(f, flow, quiet);
    // Where each register that is assigned once gets its value, and where something is surely read through it
    // for the first time.
    let mut made = vec![NONE; f.regs.len()];
    let mut read = vec![NONE; f.regs.len()];
    let mut object = vec![false; f.regs.len()];
    f.objects.iter().for_each(|v| object[v.0 as usize] = true);
    for &b in &flow.order {
        let mut sure = true;
        for i in &f.blocks[b as usize].insts {
            let at = match i {
                Inst::Exit { .. } => {
                    sure = false;
                    continue;
                }
                Inst::Load { a, .. } | Inst::Store { a, .. } | Inst::Index { len: a, .. } => Some(a),
                _ => None,
            };
            if let Some(Addr { base: Base::V(v), .. }) = at {
                if sure && read[v.0 as usize] == NONE {
                    read[v.0 as usize] = b;
                }
            }
            i.defs(&mut |v| made[v.0 as usize] = b);
            if let Inst::Call(c) = i {
                if touch::makes_object(c) {
                    object[c.rets[0].0 as usize] = true;
                }
            }
        }
    }
    for l in 0..flow.loops.len() as u32 {
        let head = flow.loops[l as usize].head;
        let mut entries = flow.preds(head).iter().filter(|p| !flow.inside(l, **p));
        let (Some(&front), None) = (entries.next(), entries.next()) else { continue };
        if f.blocks[front as usize].term != Term::Jump(B(head)) || f.blocks[head as usize].cold {
            continue;
        }
        let calls = changes.calls[l as usize];
        let mut left = if calls { VALUES_WITH_CALLS } else { VALUES };
        let mut moved: Vec<Inst> = vec![];
        // The blocks that are surely executed, one after the other.
        let mut at = head;
        let mut seen: Vec<u32> = vec![];
        // Nothing before this point can leave the loop or end the program.
        let mut sure = true;
        // Something in these objects is read in every round.
        let mut here: Vec<V> = vec![];
        loop {
            seen.push(at);
            let mut insts = std::mem::take(&mut f.blocks[at as usize].insts);
            insts.retain(|i| {
                if let (true, Inst::Load { a, .. } | Inst::Store { a, .. } | Inst::Index { len: a, .. }) = (sure, i) {
                    if let Base::V(v) = a.base {
                        here.push(v);
                    }
                }
                let movable = match i {
                    Inst::Load { a: a @ Addr { base, .. }, mem, k, .. } => {
                        changes.touched[l as usize] & touch::read(*mem, a, *k) == 0
                            && (sure
                                || *mem == Mem::Global
                                || *mem == Mem::Head
                                    && matches!(base, Base::V(v) if object[v.0 as usize]
                                        || here.contains(v)
                                        || is_known(*v, &read, flow, front)))
                    }
                    Inst::Index { len, .. } => {
                        sure && changes.touched[l as usize] & touch::read(Mem::Head, len, Kind::I64) == 0
                    }
                    Inst::Div { .. } | Inst::Shift { .. } => sure,
                    i => is_plain(i),
                };
                let mut stays = true;
                i.uses(&mut |v| {
                    let at = made[v.0 as usize];
                    stays &= if changes.multi[v.0 as usize] == NONE {
                        at == NONE || !flow.inside(l, at)
                    } else {
                        !changes.assigns(l, v)
                    }
                });
                let mut once = true;
                i.defs(&mut |v| {
                    once &= changes.multi[v.0 as usize] == NONE && !(calls && f.regs[v.0 as usize] == Class::Float)
                });
                if movable && stays && once {
                    let again = moved.iter().any(|m| same(m, i));
                    if again || left > 0 {
                        left -= !again as usize;
                        i.defs(&mut |v| {
                            made[v.0 as usize] = front;
                            // Maybe a check that comes first ends the program.
                            object[v.0 as usize] &= sure;
                        });
                        moved.push(i.clone());
                        return false;
                    }
                }
                sure &= !may_end(i, quiet);
                true
            });
            f.blocks[at as usize].insts = insts;
            match f.blocks[at as usize].term {
                Term::Jump(t) if flow.inside(l, t.0) && !seen.contains(&t.0) => at = t.0,
                _ => break,
            }
        }
        // In the other blocks, lengths and places of elements of lists that exist for sure.
        let mut rest: Vec<u32> = flow.loops[l as usize].blocks.clone();
        rest.retain(|b| !f.blocks[*b as usize].cold && !seen.contains(b));
        for b in rest {
            let mut insts = std::mem::take(&mut f.blocks[b as usize].insts);
            insts.retain(|i| {
                let Inst::Load { d, a: a @ Addr { base, index: None, .. }, mem, k } = i else { return true };
                let steady = match (mem, base) {
                    (Mem::Head, Base::V(v)) => {
                        let at = made[v.0 as usize];
                        changes.multi[v.0 as usize] == NONE
                            && (at == NONE || !flow.inside(l, at))
                            && (object[v.0 as usize] || is_known(*v, &read, flow, front))
                    }
                    (Mem::Global, Base::Sym(_)) => true,
                    _ => false,
                };
                if !steady
                    || changes.touched[l as usize] & touch::read(*mem, a, *k) != 0
                    || changes.multi[d.0 as usize] != NONE
                    || calls && f.regs[d.0 as usize] == Class::Float
                {
                    return true;
                }
                let again = moved.iter().any(|m| same(m, i));
                if !again && left == 0 {
                    return true;
                }
                left -= !again as usize;
                made[d.0 as usize] = front;
                object[d.0 as usize] = false;
                moved.push(i.clone());
                false
            });
            f.blocks[b as usize].insts = insts;
        }
        for i in &moved {
            // What was read in the loop is read in front of it now.
            if let Inst::Load { a: Addr { base: Base::V(v), .. }, .. } = i {
                if read[v.0 as usize] == NONE || !flow.passes(read[v.0 as usize], front) {
                    read[v.0 as usize] = front;
                }
            }
        }
        f.blocks[front as usize].insts.extend(moved);
    }
}

/// Something was surely read from the same object on every way to `front`.
fn is_known(v: V, read: &[u32], flow: &Flow, front: u32) -> bool {
    read[v.0 as usize] != NONE && flow.passes(read[v.0 as usize], front)
}

/// The result depends only on registers, and there is always one.
fn is_plain(i: &Inst) -> bool {
    match i {
        Inst::Bin { .. }
        | Inst::MulHigh { .. }
        | Inst::Neg { .. }
        | Inst::Not { .. }
        | Inst::Ext { .. }
        | Inst::FloatBin { .. }
        | Inst::FloatFn { .. }
        | Inst::IntToFloat { .. }
        | Inst::FloatToFloat { .. }
        | Inst::FloatToInt { .. }
        | Inst::Bits { .. } => true,
        Inst::Set { c, .. } | Inst::Select { c, .. } => !matches!(c, Cmp::Mem { .. }),
        _ => false,
    }
}

/// The following instruction may not be reached, or something has happened that the user sees.
fn may_end(i: &Inst, quiet: bool) -> bool {
    match i {
        Inst::Exit { .. }
        | Inst::Check { .. }
        | Inst::Index { .. }
        | Inst::Div { .. }
        | Inst::Shift { .. }
        | Inst::Call(_) => true,
        Inst::Release { .. } => !quiet,
        _ => false,
    }
}

/// Both give the same, if nothing changes in between.
fn same(a: &Inst, b: &Inst) -> bool {
    use Inst::*;
    match (a, b) {
        (Load { k, a, .. }, Load { k: k2, a: a2, .. }) => k == k2 && a == a2,
        (Index { i, len, .. }, Index { i: i2, len: len2, .. }) => i == i2 && len == len2,
        (Bin { op, w, a, b, .. }, Bin { op: op2, w: w2, a: a2, b: b2, .. }) => (op, w, a, b) == (op2, w2, a2, b2),
        _ => false,
    }
}
