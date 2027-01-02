//! The frame of a function, its start and its ends, and the walk over the blocks.

use super::*;
use crate::ra::{CALLER_SAVED, NOWHERE};

/// Bytes below `rsp` that a function may use without moving it.
const RED_ZONE: i32 = 128;
/// A bigger step could jump over the page behind the end of the stack.
const PAGE: i32 = 4096;
/// Blocks up to this length are written again instead of being jumped to.
const SHORT: usize = 3;

#[derive(Default)]
pub struct Frame {
    /// Without the callee-saved registers.
    pub size: i32,
    /// Callee-saved registers that the function pushes.
    pub pushed: u32,
    /// Registers that are saved around calls; each one has its own place.
    saved: u32,
    saved_at: i32,
    spills_at: i32,
}

impl Enc<'_> {
    pub fn function(&mut self) {
        self.lay_out();
        for _ in 0..self.f.blocks.len() {
            self.a.label();
        }
        self.find_loops();
        self.prologue();
        self.parameters();
        for i in 0..self.ra.order.len() {
            let b = self.ra.order[i];
            let next = self.ra.order.get(i + 1).copied();
            if self.heads[b as usize] {
                self.a.align(10);
            }
            self.a.bind(Label(b));
            self.flags = None;
            self.block(b, next);
        }
        self.cold = true;
        self.rare_paths();
    }

    /// Decides where everything in the frame lies.
    fn lay_out(&mut self) {
        let mut stack = 0;
        for call in &self.ra.calls {
            stack = stack.max(call.stack as i32 * 8);
            self.frame.saved |= self.ra.across(call.at) & CALLER_SAVED;
        }
        self.frame.pushed = self.ra.callee_saved.count_ones();
        self.frame.saved_at = stack;
        self.frame.spills_at = stack + self.frame.saved.count_ones() as i32 * 8;
        let mut size = self.frame.spills_at + self.ra.spills as i32 * 8;
        self.slots.clear();
        self.slots.resize(self.f.slots.len(), 0);
        let wide = self.f.slots.iter().any(|s| s.align > 8);
        if wide {
            size = (size + 15) & !15;
        }
        for big in [true, false] {
            for (s, at) in self.f.slots.iter().zip(self.slots.iter_mut()) {
                if (s.align > 8) == big {
                    *at = size;
                    size += if big { (s.size as i32 + 15) & !15 } else { (s.size as i32 + 7) & !7 };
                }
            }
        }
        // `rsp` is a multiple of 16 where a function is called, and for slots that need it.
        if (wide || !self.ra.calls.is_empty()) && (size + 8 * self.frame.pushed as i32 + 8) % 16 != 0 {
            size += 8;
        }
        self.frame.size = size;
        self.moved = if self.is_red() { -size } else { 0 };
    }

    /// The function does not move `rsp`, its frame lies below. On Windows that memory can change at any time.
    pub fn is_red(&self) -> bool {
        let fits = self.ra.calls.is_empty() && !self.ra.tail_call && self.frame.size <= RED_ZONE;
        fits && self.o.system == System::Linux
    }

    /// Bytes from `rsp` to the first argument on the stack, when `rsp` is where it belongs.
    pub fn arguments_at(&self) -> i32 {
        self.frame.size + 8 * self.frame.pushed as i32 + 8
    }

    /// Something in the frame, by its distance from the normal `rsp`.
    pub fn local(&self, at: i32) -> M {
        M::at(RSP, at + self.moved)
    }

    pub fn spill_at(&self, n: u32) -> i32 {
        self.frame.spills_at + 8 * n as i32
    }

    /// Where register `r` (a bit number of `ra::Set`) is saved around calls.
    pub fn save_at(&self, r: u32) -> i32 {
        self.frame.saved_at + 8 * (self.frame.saved & ((1 << r) - 1)).count_ones() as i32
    }

    fn prologue(&mut self) {
        for r in bits(self.ra.callee_saved) {
            self.a.push(r as Reg);
        }
        let mut size = if self.is_red() { 0 } else { self.frame.size };
        if size >= 8 * PAGE {
            let again = self.a.label();
            self.a.mov_i(R11, (size / PAGE) as i64);
            self.a.bind(again);
            self.a.alu_i(Alu::Sub, W::W64, RSP, PAGE);
            self.touch();
            self.a.alu_i(Alu::Sub, W::W32, R11, 1);
            self.a.jcc(C::Ne, again);
            size %= PAGE;
        }
        while size >= PAGE - 256 {
            self.a.alu_i(Alu::Sub, W::W64, RSP, PAGE.min(size));
            self.touch();
            size -= PAGE.min(size);
        }
        self.move_rsp(-size);
    }

    fn touch(&mut self) {
        self.a.test(W::W32, RAX, &Rm::M(M::at(RSP, 0)));
    }

    /// Adds to `rsp`. Changes the flags.
    pub fn move_rsp(&mut self, by: i32) {
        match by {
            0 => {}
            // The constant is one byte.
            128 => self.a.alu_i(Alu::Sub, W::W64, RSP, -128),
            _ if by < 0 => self.a.alu_i(Alu::Sub, W::W64, RSP, -by),
            _ => self.a.alu_i(Alu::Add, W::W64, RSP, by),
        }
    }

    /// Undoes the prologue.
    pub fn epilogue(&mut self) {
        if !self.is_red() {
            self.move_rsp(self.frame.size);
        }
        for r in bits(self.ra.callee_saved).rev() {
            self.a.pop(r as Reg);
        }
    }

    // --------------------------------------------------------------- blocks

    /// Finds the places that loops jump back to.
    fn find_loops(&mut self) {
        self.heads.clear();
        self.heads.resize(self.f.blocks.len(), false);
        for &b in &self.ra.order {
            let block = &self.f.blocks[b as usize];
            if block.cold || block.depth == 0 {
                continue;
            }
            block.term.targets(&mut |t| {
                let t = self.ra.forward[t.0 as usize];
                if self.ra.first[t as usize] > self.ra.first[b as usize] {
                    return;
                }
                if matches!(block.term, Term::Jump(_)) && self.is_short(t) {
                    // The test of the loop is written again at its end.
                    self.f.blocks[t as usize].term.targets(&mut |t| {
                        let t = self.ra.forward[t.0 as usize];
                        self.heads[t as usize] |= self.ra.first[t as usize] <= self.ra.first[b as usize];
                    });
                } else {
                    self.heads[t as usize] = true;
                }
            });
        }
    }

    /// A copy of the block costs hardly more than a jump to it.
    fn is_short(&self, b: u32) -> bool {
        let block = &self.f.blocks[b as usize];
        let long = |i: &Inst| matches!(i, Inst::Call(_) | Inst::Div { .. } | Inst::Release { .. } | Inst::Alloc { .. });
        !block.cold
            && matches!(block.term, Term::If { .. } | Term::Ret(_))
            && block.insts.len() <= SHORT
            && !block.insts.iter().any(long)
    }

    fn block(&mut self, b: u32, next: Option<u32>) {
        let f = self.f;
        let block = &f.blocks[b as usize];
        let (at, cold) = (self.at, self.cold);
        self.at = self.ra.first[b as usize];
        self.cold = block.cold;
        for (k, inst) in block.insts.iter().enumerate() {
            if !self.ra.is_gone(self.at) {
                self.mark(b, k);
                match inst {
                    Inst::Index { d, i, len, loc } if self.look(b, *d, *i, len, *loc) => {}
                    inst => self.inst(inst),
                }
            }
            self.end_views();
            self.at += 1;
        }
        self.mark(b, block.insts.len());
        self.term(&block.term, next);
        self.end_views();
        (self.at, self.cold) = (at, cold);
    }

    fn mark(&mut self, b: u32, k: usize) {
        if let Some(marks) = &mut self.marks {
            marks.push((b, k as u32, self.a.here()));
        }
    }

    pub fn target(&self, b: B) -> u32 {
        let b = self.ra.forward[b.0 as usize];
        debug_assert!(self.ra.first[b as usize] != NOWHERE);
        b
    }

    pub fn term(&mut self, t: &Term, next: Option<u32>) {
        match t {
            Term::Jump(b) => {
                let b = self.target(*b);
                if Some(b) == next {
                } else if !self.copying && !self.cold && self.is_short(b) {
                    self.copying = true;
                    self.block(b, next);
                    self.copying = false;
                } else {
                    self.a.jmp(Label(b));
                }
            }
            Term::If { c, yes, no } => {
                let (yes, no) = (self.target(*yes), self.target(*no));
                let when = self.cmp(c);
                if Some(yes) == next {
                    self.jump_unless(when, Label(no));
                } else {
                    self.jump_if(when, Label(yes));
                    if Some(no) != next {
                        self.a.jmp(Label(no));
                    }
                }
            }
            Term::Ret(vs) => {
                self.results(vs);
                self.epilogue();
                self.a.ret();
            }
            Term::TailCall(c) => self.tail_call(c),
            Term::Never => {}
        }
    }
}

/// The registers of a set as bit numbers.
pub fn bits(set: u32) -> impl DoubleEndedIterator<Item = u32> {
    struct Bits(u32);
    impl Iterator for Bits {
        type Item = u32;
        fn next(&mut self) -> Option<u32> {
            let r = self.0.trailing_zeros();
            self.0 &= self.0.wrapping_sub(1);
            (r < 32).then_some(r)
        }
    }
    impl DoubleEndedIterator for Bits {
        fn next_back(&mut self) -> Option<u32> {
            let r = 31u32.checked_sub(self.0.leading_zeros())?;
            self.0 &= !(1 << r);
            Some(r)
        }
    }
    Bits(set)
}
