//! Calls of small functions become their code.

use super::Context;
use crate::mir::*;

/// What a small function may have: instructions that are executed often, and all of them.
const SMALL: u32 = 16;
const SMALL_WITH_COLD: usize = 32;
/// A call costs as much as this many instructions.
const CALL: u32 = 4;
/// Functions are inlined into inlined ones up to this depth.
const DEPTH: u8 = 3;
/// A function grows by at most this many instructions, or doubles.
const GROWTH: usize = 400;

pub fn is_small(f: &Fun, me: u32) -> bool {
    let size: usize = f.blocks.iter().map(|b| b.insts.len()).sum();
    if f.blocks.len() > 10 || !f.slots.is_empty() || size > SMALL_WITH_COLD {
        return false;
    }
    let mut cost = 0;
    for b in &f.blocks {
        let last = if let Term::TailCall(c) = &b.term { Some(c) } else { None };
        for c in b.insts.iter().filter_map(|i| if let Inst::Call(c) = i { Some(c) } else { None }).chain(last) {
            if c.to == Callee::Sym(Sym::Fun(me)) {
                return false;
            }
            cost += if b.cold { 0 } else { CALL };
        }
        if b.depth > 0 {
            return false;
        }
        cost += if b.cold { 0 } else { b.insts.len() as u32 };
    }
    cost <= SMALL
}

/// Copies the code of small functions to where they are called. Gives the new order of the blocks, if anything
/// was copied.
pub fn run(f: &mut Fun, me: usize, cx: &Context) -> Option<Vec<B>> {
    let old = f.blocks.len();
    let target = |i: &Inst| match i {
        Inst::Call(c) if !c.cold => match c.to {
            Callee::Sym(Sym::Fun(n)) if cx.small[n as usize] && n as usize != me && fits(c, &cx.funs[n as usize]) => {
                Some(n as usize)
            }
            _ => None,
        },
        _ => None,
    };
    if !f.blocks.iter().any(|b| !b.cold && b.insts.iter().any(|i| target(i).is_some())) {
        return None;
    }
    let size = |f: &Fun| f.blocks.iter().map(|b| b.insts.len()).sum::<usize>();
    let mut left = GROWTH.max(size(f));
    let mut order = Vec::with_capacity(old * 2);
    // Blocks that are still to be looked at, the next one last, with the depth of inlining.
    let mut todo: Vec<(u32, u8)> = (0..old as u32).rev().map(|b| (b, 0)).collect();
    while let Some((b, depth)) = todo.pop() {
        order.push(B(b));
        let block = &mut f.blocks[b as usize];
        if block.cold || depth >= DEPTH {
            continue;
        }
        let found = block.insts.iter().enumerate().find_map(|(i, inst)| target(inst).map(|n| (i, n)));
        let Some((at, n)) = found else { continue };
        let g = &cx.funs[n];
        let Some(rest) = left.checked_sub(size(g)) else { continue };
        left = rest;
        let rest = block.insts.split_off(at + 1);
        let Some(Inst::Call(call)) = block.insts.pop() else { unreachable!() };
        let (loops, term) = (block.depth, std::mem::replace(&mut block.term, Term::Never));
        let (regs, first) = (f.regs.len() as u32, f.blocks.len() as u32);
        let after = B(first + g.blocks.len() as u32);
        let block = &mut f.blocks[b as usize];
        for (p, a) in g.params.iter().zip(&call.args) {
            let d = V(regs + p.0);
            block.insts.push(match *a {
                Arg::V(s) => Inst::Mov { d, s },
                Arg::Int(v) => Inst::Int { d, v },
                Arg::Lea(a) => Inst::Lea { d, a },
            });
        }
        block.term = Term::Jump(B(first));
        f.regs.extend(&g.regs);
        f.objects.extend(g.objects.iter().map(|v| V(v.0 + regs)));
        for block in &g.blocks {
            let mut block = block.clone();
            block.depth += loops;
            for i in &mut block.insts {
                i.each_mut(&mut |v, _| v.0 += regs);
            }
            block.term.each_mut(&mut |v| v.0 += regs);
            block.retarget(&mut |t| t.0 += first);
            match std::mem::replace(&mut block.term, Term::Jump(after)) {
                Term::Ret(vs) => block.insts.extend(call.rets.iter().zip(vs).map(|(&d, s)| Inst::Mov { d, s })),
                Term::TailCall(mut c) => {
                    c.rets.clone_from(&call.rets);
                    block.insts.push(Inst::Call(c));
                }
                other => block.term = other,
            }
            f.blocks.push(block);
        }
        f.blocks.push(Block { insts: rest, term, cold: false, depth: loops });
        todo.push((after.0, depth));
        todo.extend((first..after.0).rev().map(|b| (b, depth + 1)));
    }
    Some(order)
}

/// The results are what the caller expects.
fn fits(c: &Call, g: &Fun) -> bool {
    c.args.len() == g.params.len()
        && g.blocks.iter().all(|b| !matches!(&b.term, Term::Ret(vs) if vs.len() != c.rets.len()))
}
