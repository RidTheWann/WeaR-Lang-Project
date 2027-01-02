//! Puts a function together, block by block.

use crate::layout::{Count, Leaf};
use crate::mir::*;
use crate::opt::tidy::tidy;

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

    /// The register for a part of a value.
    pub fn leaf(&mut self, l: &Leaf) -> V {
        let v = self.v(l.kind.class());
        if l.count != Count::No && !l.null {
            self.f.objects.push(v);
        }
        v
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

    /// The function, with its blocks in the order in which they were begun.
    pub fn finish(mut self) -> Fun {
        self.f.blocks = tidy(self.blocks, &self.order);
        self.f
    }
}
