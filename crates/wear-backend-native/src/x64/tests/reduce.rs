//! Makes a program smaller that shows a mistake.

use super::random::Program;
use crate::mir::*;

/// Changes the program step by step as long as `fails` stays true.
pub fn reduce(p: &mut Program, fails: &mut dyn FnMut(&Program) -> bool) {
    loop {
        let before = size(p);
        for f in 0..p.funs.len() {
            terms(p, f, fails);
            // Parts of a block first, then single instructions.
            for step in [16, 4, 1] {
                insts(p, f, step, fails);
            }
            operands(p, f, fails);
        }
        if size(p) == before {
            return;
        }
    }
}

fn size(p: &Program) -> usize {
    p.funs.iter().flat_map(|f| &f.blocks).map(|b| format!("{b:?}").len()).sum()
}

fn attempt(p: &mut Program, fails: &mut dyn FnMut(&Program) -> bool, change: impl FnOnce(&mut Program)) -> bool {
    let mut new = p.clone();
    change(&mut new);
    if format!("{:?}", new.funs) == format!("{:?}", p.funs) || !fails(&new) {
        return false;
    }
    *p = new;
    true
}

/// Every branch goes one way only, calls at the end become returns.
fn terms(p: &mut Program, f: usize, fails: &mut dyn FnMut(&Program) -> bool) {
    for b in 0..p.funs[f].blocks.len() {
        if let Term::If { yes, no, .. } = p.funs[f].blocks[b].term {
            for to in [yes, no] {
                if attempt(p, fails, |p| p.funs[f].blocks[b].term = Term::Jump(to)) {
                    break;
                }
            }
        }
        if let Term::Jump(to) = p.funs[f].blocks[b].term {
            // Joins two blocks.
            if to.0 as usize != b {
                attempt(p, fails, |p| {
                    let next = p.funs[f].blocks[to.0 as usize].clone();
                    let b = &mut p.funs[f].blocks[b];
                    b.insts.extend(next.insts);
                    b.term = next.term;
                });
            }
        }
    }
    // Blocks without a way to them are empty.
    let mut seen = vec![false; p.funs[f].blocks.len()];
    let mut todo = vec![0usize];
    while let Some(b) = todo.pop() {
        if std::mem::replace(&mut seen[b], true) {
            continue;
        }
        let block = &p.funs[f].blocks[b];
        block.term.targets(&mut |b| todo.push(b.0 as usize));
        for i in &block.insts {
            if let Inst::Exit { to, .. } = i {
                todo.push(to.0 as usize);
            }
        }
    }
    attempt(p, fails, |p| {
        for (b, _) in p.funs[f].blocks.iter_mut().zip(&seen).filter(|(_, s)| !**s) {
            b.insts.clear();
            b.term = Term::Never;
        }
    });
}

/// Leaves instructions out. Results that somebody needs become constants.
fn insts(p: &mut Program, f: usize, step: usize, fails: &mut dyn FnMut(&Program) -> bool) {
    for b in 0..p.funs[f].blocks.len() {
        let mut end = p.funs[f].blocks[b].insts.len();
        while end > 0 {
            let from = end.saturating_sub(step);
            let gone = attempt(p, fails, |p| {
                p.funs[f].blocks[b].insts.drain(from..end);
            });
            if !gone {
                attempt(p, fails, |p| {
                    let f = &mut p.funs[f];
                    let old: Vec<Inst> = f.blocks[b].insts.drain(from..end).collect();
                    let mut new = vec![];
                    for i in &old {
                        i.defs(&mut |d| {
                            new.push(match f.regs[d.0 as usize] {
                                Class::Int => Inst::Int { d, v: 1 },
                                Class::Float => Inst::Float { d, v: 1.0, w: F::F64 },
                            })
                        });
                    }
                    f.blocks[b].insts.splice(from..from, new);
                });
            }
            end = from;
        }
    }
}

/// Fewer arguments and results, smaller numbers.
fn operands(p: &mut Program, f: usize, fails: &mut dyn FnMut(&Program) -> bool) {
    for b in 0..p.funs[f].blocks.len() {
        for i in 0..p.funs[f].blocks[b].insts.len() {
            match &p.funs[f].blocks[b].insts[i] {
                Inst::Call(c) => {
                    for k in (0..c.rets.len()).rev() {
                        attempt(p, fails, |p| {
                            if let Inst::Call(c) = &mut p.funs[f].blocks[b].insts[i] {
                                c.rets.truncate(k);
                            }
                        });
                    }
                }
                Inst::Int { v, .. } if *v != 1 && *v != 0 => {
                    attempt(p, fails, |p| {
                        if let Inst::Int { v, .. } = &mut p.funs[f].blocks[b].insts[i] {
                            *v = 1;
                        }
                    });
                }
                _ => {}
            }
        }
    }
    if p.funs[f].slots.iter().any(|s| s.size > 64) {
        attempt(p, fails, |p| p.funs[f].slots.retain(|s| s.size <= 64));
    }
}
