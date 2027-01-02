//! Puts a function together, block by block.

use crate::mir::*;

/// Blocks are numbered when they are made and get their place in the code when they are begun.
pub struct Build {
    pub f: Fun,
    blocks: Vec<Block>,
    /// The last instruction of a block has been written.
    done: Vec<bool>,
    order: Vec<B>,
    cur: B,
    /// Number of loops around the current position.
    pub depth: u8,
    /// The code that is written now runs rarely: new blocks are cold.
    pub cold: bool,
    /// Frame memory that the current statement does not need any more, by size.
    free_slots: Vec<(Slot, SlotInfo)>,
    /// Frame memory that is given back at the end of the statement.
    used_slots: Vec<(Slot, SlotInfo)>,
}

impl Build {
    pub fn new(name: String) -> Build {
        let mut b = Build {
            f: Fun { name, ..Fun::default() },
            blocks: vec![],
            done: vec![],
            order: vec![],
            cur: B(0),
            depth: 0,
            cold: false,
            free_slots: vec![],
            used_slots: vec![],
        };
        let entry = b.block();
        b.begin(entry);
        b
    }

    // ----------------------------------------------------------- registers

    pub fn v(&mut self, class: Class) -> V {
        self.f.regs.push(class);
        V(self.f.regs.len() as u32 - 1)
    }

    pub fn int(&mut self) -> V {
        self.v(Class::Int)
    }

    pub fn float(&mut self) -> V {
        self.v(Class::Float)
    }

    pub fn param(&mut self, class: Class) -> V {
        let v = self.v(class);
        self.f.params.push(v);
        v
    }

    // ---------------------------------------------------------- instructions

    pub fn inst(&mut self, i: Inst) {
        if self.done[self.cur.0 as usize] {
            // Nothing leads here; such blocks are dropped in the end.
            let b = self.block();
            self.begin(b);
        }
        self.blocks[self.cur.0 as usize].insts.push(i);
    }

    pub fn bin(&mut self, op: IntOp, w: W, a: V, b: Opnd) -> V {
        let d = self.int();
        self.inst(Inst::Bin { op, w, d, a, b });
        d
    }

    pub fn load(&mut self, k: Kind, a: Addr, mem: Mem) -> V {
        let d = self.v(k.class());
        self.inst(Inst::Load { d, k, a, mem });
        d
    }

    pub fn store(&mut self, k: Kind, a: Addr, s: Opnd, mem: Mem) {
        self.inst(Inst::Store { k, a, s, mem });
    }

    pub fn lea(&mut self, a: Addr) -> V {
        let d = self.int();
        self.inst(Inst::Lea { d, a });
        d
    }

    pub fn call(&mut self, to: Callee, args: Vec<Arg>, rets: Vec<V>, cold: bool) {
        self.inst(Inst::Call(Box::new(Call { to, args, rets, cold })));
    }

    /// Call of a function with at most one result, an integer or a pointer.
    pub fn call_int(&mut self, to: Sym, args: Vec<Arg>) -> V {
        let d = self.int();
        self.call(Callee::Sym(to), args, vec![d], false);
        d
    }

    pub fn call_unit(&mut self, to: Sym, args: Vec<Arg>) {
        self.call(Callee::Sym(to), args, vec![], false);
    }

    // -------------------------------------------------------------- blocks

    pub fn block(&mut self) -> B {
        self.blocks.push(Block { insts: vec![], term: Term::Never, cold: self.cold, depth: self.depth });
        self.done.push(false);
        B(self.blocks.len() as u32 - 1)
    }

    pub fn cold_block(&mut self) -> B {
        let b = self.block();
        self.blocks[b.0 as usize].cold = true;
        b
    }

    /// The following code belongs to `b`, which comes next in the code.
    pub fn begin(&mut self, b: B) {
        self.order.push(b);
        self.cur = b;
    }

    /// Goes on writing a block that is not finished.
    pub fn resume(&mut self, b: B) {
        self.cur = b;
    }

    pub fn current(&self) -> B {
        self.cur
    }

    pub fn term(&mut self, t: Term) {
        let i = self.cur.0 as usize;
        if !self.done[i] {
            self.done[i] = true;
            self.blocks[i].term = t;
        }
    }

    pub fn jump(&mut self, b: B) {
        self.term(Term::Jump(b));
    }

    pub fn branch(&mut self, c: Cmp, yes: B, no: B) {
        self.term(Term::If { c, yes, no });
    }

    /// Takes the blocks that were begun since `order` had `n` of them away, for another place.
    pub fn take_order(&mut self, n: usize) -> Vec<B> {
        self.order.split_off(n)
    }

    pub fn order_len(&self) -> usize {
        self.order.len()
    }

    pub fn put_order(&mut self, blocks: Vec<B>) {
        self.order.extend(blocks);
    }

    // --------------------------------------------------------------- frame

    pub fn slot(&mut self, size: u32, align: u32) -> Slot {
        self.f.slots.push(SlotInfo { size: size.next_multiple_of(8).max(8), align: align.max(8) });
        Slot(self.f.slots.len() as u32 - 1)
    }

    /// Memory for the current statement.
    pub fn temp_slot(&mut self, size: u32) -> Slot {
        let size = size.next_multiple_of(8).max(8);
        let found = self.free_slots.iter().position(|(_, i)| i.size >= size && i.size <= size * 2);
        let s = match found {
            Some(i) => self.free_slots.swap_remove(i),
            None => (self.slot(size, 8), SlotInfo { size, align: 8 }),
        };
        self.used_slots.push(s);
        s.0
    }

    pub fn temp_mark(&self) -> usize {
        self.used_slots.len()
    }

    /// The statement that began at `mark` is over.
    pub fn free_temps(&mut self, mark: usize) {
        self.free_slots.extend(self.used_slots.drain(mark..));
    }

    // -------------------------------------------------------------- finish

    /// Drops what cannot be reached, skips empty blocks, joins blocks that follow each other.
    pub fn finish(mut self) -> Fun {
        let n = self.blocks.len();
        // Where a jump to each block ends up.
        let goal: Vec<u32> = (0..n as u32)
            .map(|b| {
                let mut at = b;
                for _ in 0..16 {
                    match &self.blocks[at as usize] {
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
            let block = &mut self.blocks[b as usize];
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
        let mut out: Vec<Block> = Vec::with_capacity(self.order.len());
        let mut kept = vec![];
        for &B(b) in &self.order {
            let b = b as usize;
            if entries[b] == 0 {
                continue;
            }
            let mut block = std::mem::replace(
                &mut self.blocks[b],
                Block { insts: vec![], term: Term::Never, cold: false, depth: 0 },
            );
            entries[b] = 0;
            while let Term::Jump(B(t)) = block.term {
                let next = &mut self.blocks[t as usize];
                if entries[t as usize] != 1 || t == 0 || next.cold != block.cold || next.depth != block.depth {
                    break;
                }
                entries[t as usize] = 0;
                block.insts.append(&mut next.insts);
                block.term = std::mem::replace(&mut next.term, Term::Never);
            }
            number[b] = kept.len() as u32;
            kept.push(b);
            out.push(block);
        }
        for block in &mut out {
            let fix = |t: &mut B| t.0 = number[t.0 as usize];
            for i in &mut block.insts {
                if let Inst::Exit { to, .. } = i {
                    fix(to);
                }
            }
            match &mut block.term {
                Term::Jump(t) => fix(t),
                Term::If { yes, no, .. } => {
                    fix(yes);
                    fix(no);
                }
                _ => {}
            }
        }
        self.f.blocks = out;
        self.f
    }
}
