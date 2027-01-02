//! What nobody needs disappears.

use super::flow::Flow;
use crate::mir::*;

/// The instruction does nothing but give its result.
fn is_pure(i: &Inst) -> bool {
    match i {
        Inst::Store { .. }
        | Inst::Div { .. }
        | Inst::Shift { .. }
        | Inst::Index { .. }
        | Inst::Check { .. }
        | Inst::Retain { .. }
        | Inst::Release { .. }
        | Inst::Alloc { .. }
        | Inst::Free { .. }
        | Inst::Exit { .. }
        | Inst::Call(_) => false,
        _ => true,
    }
}

fn slots(a: &Addr, f: &mut impl FnMut(Slot)) {
    if let Base::Slot(s) = a.base {
        f(s);
    }
}

/// Slots whose contents somebody can read.
fn read_slots(f: &Fun) -> Vec<bool> {
    let mut read = vec![false; f.slots.len()];
    let mut see = |s: Slot| read[s.0 as usize] = true;
    let call = |c: &Call, see: &mut dyn FnMut(Slot)| {
        if let Callee::Mem(a) = &c.to {
            slots(a, &mut |s| see(s));
        }
        for a in &c.args {
            if let Arg::Lea(a) = a {
                slots(a, &mut |s| see(s));
            }
        }
    };
    for b in &f.blocks {
        for i in &b.insts {
            match i {
                Inst::Lea { a, .. } | Inst::Load { a, .. } | Inst::Index { len: a, .. } => slots(a, &mut see),
                Inst::Set { c: Cmp::Mem { a, .. }, .. }
                | Inst::Select { c: Cmp::Mem { a, .. }, .. }
                | Inst::Check { c: Cmp::Mem { a, .. }, .. }
                | Inst::Exit { c: Cmp::Mem { a, .. }, .. } => slots(a, &mut see),
                Inst::Call(c) => call(c, &mut see),
                _ => {}
            }
        }
        match &b.term {
            Term::If { c: Cmp::Mem { a, .. }, .. } => slots(a, &mut see),
            Term::TailCall(c) => call(c, &mut see),
            _ => {}
        }
    }
    read
}

pub fn run(f: &mut Fun, flow: &Flow) {
    let mut uses = vec![0u32; f.regs.len()];
    let mut count = |v: V| uses[v.0 as usize] += 1;
    for &b in &flow.order {
        let b = &f.blocks[b as usize];
        b.insts.iter().for_each(|i| i.uses(&mut count));
        b.term.uses(&mut count);
    }
    let read = if f.slots.is_empty() { vec![] } else { read_slots(f) };
    for &b in flow.order.iter().rev() {
        let insts = &mut f.blocks[b as usize].insts;
        let mut keep = vec![true; insts.len()];
        let mut all = true;
        for (i, k) in insts.iter().zip(&mut keep).rev() {
            let mut needed = false;
            if is_pure(i) {
                i.defs(&mut |v| needed |= uses[v.0 as usize] > 0);
            } else {
                needed = !matches!(i, Inst::Store { a: Addr { base: Base::Slot(s), .. }, .. } if !read[s.0 as usize]);
            }
            if !needed {
                i.uses(&mut |v| uses[v.0 as usize] -= 1);
                *k = false;
                all = false;
            }
        }
        if !all {
            let mut keep = keep.into_iter();
            insts.retain(|_| keep.next().unwrap());
        }
    }
    // Memory in the frame that nobody uses any more.
    for (s, read) in f.slots.iter_mut().zip(&read) {
        if !read {
            s.size = 0;
        }
    }
}
