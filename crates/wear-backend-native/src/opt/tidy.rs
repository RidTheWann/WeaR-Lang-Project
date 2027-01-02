//! Puts blocks in order.

use crate::mir::*;

/// The blocks in the given order, without those that cannot be reached and without empty ones. Blocks that follow
/// each other become one.
pub fn tidy(mut blocks: Vec<Block>, order: &[B]) -> Vec<Block> {
    let n = blocks.len();
    if blocks.iter().any(|b| b.term == Term::Never && !may_end(b)) {
        nowhere(&mut blocks);
    }
    // Where a jump to each block ends up.
    let goal: Vec<u32> = (0..n as u32)
        .map(|b| {
            let mut at = b;
            for _ in 0..16 {
                match &blocks[at as usize] {
                    Block { insts, term: Term::Jump(t), .. } if insts.is_empty() && t.0 != at => at = t.0,
                    _ => break,
                }
            }
            at
        })
        .collect();
    let mut entries = vec![0u32; n];
    let mut todo = vec![0u32];
    entries[0] = 1;
    while let Some(b) = todo.pop() {
        let block = &mut blocks[b as usize];
        let mut reach = |t: &mut B| {
            t.0 = goal[t.0 as usize];
            entries[t.0 as usize] += 1;
            if entries[t.0 as usize] == 1 {
                todo.push(t.0);
            }
        };
        for i in &mut block.insts {
            if let Inst::Exit { to, .. } = i {
                reach(to);
            }
        }
        match &mut block.term {
            Term::Jump(t) => reach(t),
            Term::If { yes, no, .. } if goal[yes.0 as usize] == goal[no.0 as usize] => {
                reach(yes);
                block.term = Term::Jump(*yes);
            }
            Term::If { yes, no, .. } => {
                reach(yes);
                reach(no);
            }
            _ => {}
        }
    }
    let mut number = vec![u32::MAX; n];
    let mut out: Vec<Block> = Vec::with_capacity(order.len());
    for &B(b) in order {
        let b = b as usize;
        if entries[b] == 0 {
            continue;
        }
        let mut block = blocks[b].take();
        entries[b] = 0;
        while let Term::Jump(B(t)) = block.term {
            let next = &mut blocks[t as usize];
            if entries[t as usize] != 1 || t == 0 || next.cold != block.cold || next.depth != block.depth {
                break;
            }
            entries[t as usize] = 0;
            block.insts.append(&mut next.insts);
            block.term = std::mem::replace(&mut next.term, Term::Never);
        }
        number[b] = out.len() as u32;
        out.push(block);
    }
    for block in &mut out {
        block.retarget(&mut |t| t.0 = number[t.0 as usize]);
    }
    out
}

/// Whether the last instruction can end the program, so that what follows is never reached.
fn may_end(b: &Block) -> bool {
    matches!(b.insts.last(), Some(Inst::Call(_) | Inst::Index { .. }))
}

/// Removes what the program never does because the way ends at `Never`, with the conditions that lead there.
fn nowhere(blocks: &mut [Block]) {
    let mut gone = vec![false; blocks.len()];
    let mut again = true;
    while std::mem::take(&mut again) {
        for b in (0..blocks.len()).rev() {
            if gone[b] {
                continue;
            }
            let block = &mut blocks[b];
            let is = |t: B| gone[t.0 as usize];
            block.insts.retain(|i| !matches!(i, Inst::Exit { to, .. } if is(*to)));
            match block.term {
                Term::Jump(t) if is(t) => block.term = Term::Never,
                Term::If { yes, no, .. } if is(yes) && is(no) => block.term = Term::Never,
                Term::If { yes, no, .. } if is(yes) => block.term = Term::Jump(no),
                Term::If { yes, no, .. } if is(no) => block.term = Term::Jump(yes),
                _ => {}
            }
            while block.term == Term::Never && !may_end(block) {
                match block.insts.pop() {
                    Some(Inst::Exit { to, .. }) => block.term = Term::Jump(to),
                    Some(_) => {}
                    None => {
                        gone[b] = true;
                        again = true;
                        break;
                    }
                }
            }
        }
    }
}
