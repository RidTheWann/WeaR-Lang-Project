//! Who jumps where, and the loops.

use crate::mir::*;

pub const NONE: u32 = u32::MAX;

/// A list for every block, one behind the other.
#[derive(Default)]
struct Lists {
    start: Vec<u32>,
    items: Vec<u32>,
}

impl Lists {
    fn of(&self, b: u32) -> &[u32] {
        &self.items[self.start[b as usize] as usize..self.start[b as usize + 1] as usize]
    }
}

pub struct Loop {
    /// The block that every way into the loop leads to.
    pub head: u32,
    /// The next loop around it.
    pub outer: u32,
    /// Its blocks without those of the loops in it.
    pub blocks: Vec<u32>,
}

pub struct Flow {
    /// Reachable blocks, each one after all blocks that lead to it, except for the ends of loops.
    pub order: Vec<u32>,
    /// Position in `order`, `NONE` for blocks that cannot be reached.
    pub place: Vec<u32>,
    succ: Lists,
    pred: Lists,
    /// The last block that every way to a block passes, by block.
    above: Vec<u32>,
    /// Inner loops come first.
    pub loops: Vec<Loop>,
    /// The innermost loop around each block.
    pub around: Vec<u32>,
}

impl Flow {
    pub fn new(f: &Fun) -> Flow {
        let n = f.blocks.len();
        let mut succ = Lists { start: Vec::with_capacity(n + 1), items: Vec::with_capacity(n * 2) };
        for b in &f.blocks {
            succ.start.push(succ.items.len() as u32);
            for i in &b.insts {
                if let Inst::Exit { to, .. } = i {
                    succ.items.push(to.0);
                }
            }
            b.term.targets(&mut |t| succ.items.push(t.0));
        }
        succ.start.push(succ.items.len() as u32);

        let mut order = Vec::with_capacity(n);
        let mut place = vec![NONE; n];
        // Blocks on the way, with the number of their targets that were visited.
        let mut stack = vec![(0u32, 0u32)];
        place[0] = 0;
        while let Some((b, next)) = stack.last_mut() {
            if let Some(&t) = succ.of(*b).get(*next as usize) {
                *next += 1;
                if place[t as usize] == NONE {
                    place[t as usize] = 0;
                    stack.push((t, 0));
                }
            } else {
                order.push(*b);
                stack.pop();
            }
        }
        order.reverse();
        for (i, b) in order.iter().enumerate() {
            place[*b as usize] = i as u32;
        }

        let mut pred = Lists { start: vec![0; n + 1], items: vec![] };
        for &b in &order {
            for &t in succ.of(b) {
                pred.start[t as usize + 1] += 1;
            }
        }
        for i in 0..n {
            pred.start[i + 1] += pred.start[i];
        }
        pred.items = vec![0; pred.start[n] as usize];
        let mut at = pred.start.clone();
        for &b in &order {
            for &t in succ.of(b) {
                pred.items[at[t as usize] as usize] = b;
                at[t as usize] += 1;
            }
        }
        let mut flow = Flow { order, place, succ, pred, above: vec![], loops: vec![], around: vec![NONE; n] };
        flow.find_above();
        flow.find_loops();
        flow
    }

    pub fn succs(&self, b: u32) -> &[u32] {
        self.succ.of(b)
    }

    /// Blocks that lead to `b`; one can be there several times.
    pub fn preds(&self, b: u32) -> &[u32] {
        self.pred.of(b)
    }

    fn find_above(&mut self) {
        self.above = vec![NONE; self.place.len()];
        self.above[0] = 0;
        loop {
            let mut changed = false;
            for &b in &self.order[1..] {
                let mut new = NONE;
                for &p in self.pred.of(b) {
                    if self.above[p as usize] == NONE {
                        continue;
                    }
                    if new == NONE {
                        new = p;
                        continue;
                    }
                    let mut p = p;
                    while new != p {
                        if self.place[p as usize] > self.place[new as usize] {
                            p = self.above[p as usize];
                        } else {
                            new = self.above[new as usize];
                        }
                    }
                }
                if self.above[b as usize] != new {
                    self.above[b as usize] = new;
                    changed = true;
                }
            }
            if !changed {
                return;
            }
        }
    }

    /// Every way to `b` passes `a`.
    pub fn passes(&self, a: u32, mut b: u32) -> bool {
        let goal = self.place[a as usize];
        if goal == NONE || self.place[b as usize] == NONE {
            return false;
        }
        while self.place[b as usize] > goal {
            b = self.above[b as usize];
        }
        a == b
    }

    fn find_loops(&mut self) {
        let mut todo = vec![];
        for at in (0..self.order.len()).rev() {
            let head = self.order[at];
            todo.extend(self.pred.of(head).iter().filter(|p| self.place[**p as usize] >= at as u32));
            if todo.is_empty() {
                continue;
            }
            if todo.iter().any(|p| !self.passes(head, *p)) {
                // Entered in the middle. No such loop is written by the lowering.
                todo.clear();
                continue;
            }
            let me = self.loops.len() as u32;
            self.loops.push(Loop { head, outer: NONE, blocks: vec![head] });
            self.around[head as usize] = me;
            while let Some(b) = todo.pop() {
                let mut l = self.around[b as usize];
                if l == NONE {
                    self.around[b as usize] = me;
                    self.loops[me as usize].blocks.push(b);
                    todo.extend(self.pred.of(b));
                    continue;
                }
                while l != me && self.loops[l as usize].outer != NONE {
                    l = self.loops[l as usize].outer;
                }
                if l != me {
                    self.loops[l as usize].outer = me;
                    todo.extend(self.pred.of(self.loops[l as usize].head));
                }
            }
        }
    }

    /// The block belongs to the loop, or to a loop in it.
    pub fn inside(&self, l: u32, b: u32) -> bool {
        let mut at = self.around[b as usize];
        while at != NONE && at != l {
            at = self.loops[at as usize].outer;
        }
        at == l
    }
}
