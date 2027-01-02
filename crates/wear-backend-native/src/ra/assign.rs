//! Third step: registers, or places in the frame.

use super::live::Life;
use super::*;

/// Which of up to 32 registers are taken, by position. Long intervals are noted for whole groups of positions.
#[derive(Default)]
pub struct Busy {
    at: Vec<Set>,
    /// By group: taken at some position, and taken at every position.
    some: Vec<Set>,
    all: Vec<Set>,
}

const GROUP: u32 = 32;

impl Busy {
    fn clear(&mut self, positions: u32) {
        let groups = positions.div_ceil(GROUP);
        self.at.clear();
        self.at.resize((groups * GROUP) as usize, 0);
        for v in [&mut self.some, &mut self.all] {
            v.clear();
            v.resize(groups as usize, 0);
        }
    }

    pub fn at(&self, p: u32) -> Set {
        self.at[p as usize] | self.all[(p / GROUP) as usize]
    }

    /// Registers that are taken somewhere between `start` and `end`, which is not included.
    fn over(&self, start: u32, end: u32) -> Set {
        let (first, last) = (start / GROUP, (end - 1) / GROUP);
        let any = |from: u32, to: u32| self.at[from as usize..to as usize].iter().fold(0, |a, b| a | b);
        let all = self.all[first as usize] | self.all[last as usize];
        if first == last {
            return all | any(start, end);
        }
        let middle = self.some[first as usize + 1..last as usize].iter().fold(0, |a, b| a | b);
        all | middle | any(start, (first + 1) * GROUP) | any(last * GROUP, end)
    }

    fn take(&mut self, start: u32, end: u32, r: Set) {
        let (first, last) = (start / GROUP, (end - 1) / GROUP);
        self.some[first as usize..=last as usize].iter_mut().for_each(|s| *s |= r);
        if first == last {
            self.at[start as usize..end as usize].iter_mut().for_each(|s| *s |= r);
            return;
        }
        self.at[start as usize..((first + 1) * GROUP) as usize].iter_mut().for_each(|s| *s |= r);
        self.all[first as usize + 1..last as usize].iter_mut().for_each(|s| *s |= r);
        self.at[(last * GROUP) as usize..end as usize].iter_mut().for_each(|s| *s |= r);
    }
}

/// A push and a pop.
const SAVE_ONCE: i64 = ((STORE + LOAD) * ONCE) as i64;
/// Callee-saved registers whose addresses take one byte more.
const LONGER: Set = int(12) | int(13);
/// Places in the frame that can be shared.
const SHARED: u32 = 32;

enum Choice {
    Reg(u8),
    /// It is better to have none.
    None,
    /// There is none, or none that calls keep for somebody who lives across calls.
    Full,
}

impl Ra {
    pub(super) fn assign(&mut self, f: &Fun) {
        if !self.hand_out(f, false) {
            self.hand_out(f, true);
        }
        for v in 0..f.regs.len() as u32 {
            let top = self.find(v);
            if top != v {
                self.set_loc(V(v), self.loc(V(top)));
            } else if self.vars[v as usize].fold != 0 {
                self.set_loc(V(v), Loc::Fold(self.vars[v as usize].fold - 1));
            }
        }
    }

    /// Gives every virtual register its place. The long lives come first; when it is `crowded`, the important ones.
    /// Returns false when it has to be repeated for a crowd.
    fn hand_out(&mut self, f: &Fun, crowded: bool) -> bool {
        let positions = 2 * self.count();
        self.regs.clear(positions);
        self.callee_saved = 0;
        self.spills = 0;
        self.locs.clear();
        self.locs.resize(f.regs.len(), Cell::default());
        // A sorted number contains the importance and the register.
        self.queue.clear();
        for (v, life) in self.lives.iter().enumerate() {
            if life.same_as != NIL || life.first == NIL {
                continue;
            }
            if life.weight <= 0 && self.vars[v].known != 0 {
                self.locs[v].set(Loc::Const);
                continue;
            }
            let key = if crowded {
                let density = life.weight.max(1) as f32 / life.length as f32;
                (!density.to_bits() as u64) << 32 | v as u64
            } else {
                (!life.length as u64) << 32 | !(v as u32) as u64
            };
            self.queue.push(key);
        }
        self.queue.sort_unstable();
        for i in 0..self.queue.len() {
            let v = self.queue[i] as u32;
            let v = if crowded { v } else { !v };
            let life = self.lives[v as usize];
            let class = f.regs[v as usize];
            let loc = match self.choose(&life, class, crowded) {
                Choice::Reg(r) => {
                    self.occupy(&life, 1 << r);
                    self.callee_saved |= 1 << r & !CALLER_SAVED;
                    Loc::Reg(r & 15)
                }
                Choice::Full if !crowded => return false,
                _ if self.vars[v as usize].known != 0 => Loc::Const,
                _ => Loc::Spill(self.place(&life, positions)),
            };
            self.set_loc(V(v), loc);
        }
        true
    }

    fn occupy(&mut self, life: &Life, r: Set) {
        let mut i = life.first;
        while let Some(iv) = self.ivs.get(i as usize) {
            self.regs.take(iv.start, iv.end, r);
            i = iv.next;
        }
    }

    /// The best free register, if it is worth it.
    fn choose(&mut self, life: &Life, class: Class, crowded: bool) -> Choice {
        let mut free = if class == Class::Int { ALL_INTS } else { ALL_FLOATS };
        let mut i = life.first;
        while let Some(iv) = self.ivs.get(i as usize) {
            free &= !self.regs.over(iv.start, iv.end);
            i = iv.next;
        }
        if life.fixed != 0 {
            free &= !(int(RAX) | int(RDX));
        }
        #[cfg(test)]
        if self.chaos != 0 {
            return self.at_random(free).map_or(Choice::None, Choice::Reg);
        }
        if free == 0 || !crowded && life.calls != 0 && class == Class::Int && free & !CALLER_SAVED == 0 {
            return Choice::Full;
        }
        // What the copies cost that a register makes unnecessary. Memory needs no copy from or to a real register.
        let mut saves = [0u32; 32];
        let (mut wanted, mut copies) = (0, 0);
        let mut h = life.hint;
        while let Some(hint) = self.hints.get(h as usize).copied() {
            h = hint.next;
            let r = if hint.to & REAL != 0 {
                copies += hint.weight as i64;
                hint.to & 31
            } else {
                let to = self.find(hint.to);
                match self.loc(V(to)) {
                    Loc::Reg(r) => r as u32 + if class == Class::Float { 16 } else { 0 },
                    _ => continue,
                }
            };
            saves[r as usize] = saves[r as usize].saturating_add(hint.weight);
            wanted |= 1 << r;
        }
        let mut best = (life.weight - copies, Choice::None);
        let used = self.callee_saved;
        let mut try_one = |from: Set| {
            if from == 0 {
                return;
            }
            let r = from.trailing_zeros() as u8;
            let mut cost = -(saves[r as usize] as i64);
            if CALLER_SAVED >> r & 1 != 0 {
                cost += life.calls as i64;
            } else if used >> r & 1 == 0 {
                cost += SAVE_ONCE;
            }
            if r == RCX {
                cost += life.shifts as i64;
            }
            if cost < best.0 {
                best = (cost, Choice::Reg(r));
            }
        };
        let mut hinted = free & wanted;
        while hinted != 0 {
            try_one(hinted);
            hinted &= hinted - 1;
        }
        let free = free & !wanted;
        try_one(free & CALLER_SAVED & !int(RCX));
        try_one(free & int(RCX));
        let callee = free & !CALLER_SAVED;
        try_one(callee & used);
        let new = callee & !used;
        try_one(if new & !LONGER != 0 { new & !LONGER } else { new });
        best.1
    }

    #[cfg(test)]
    fn at_random(&mut self, free: Set) -> Option<u8> {
        self.chaos ^= self.chaos << 13;
        self.chaos ^= self.chaos >> 7;
        self.chaos ^= self.chaos << 17;
        let n = free.count_ones();
        if n == 0 || self.chaos % 5 == 0 {
            return None;
        }
        let mut left = free;
        for _ in 0..(self.chaos >> 8) % n as u64 {
            left &= left - 1;
        }
        Some(left.trailing_zeros() as u8)
    }

    /// A place in the frame.
    fn place(&mut self, life: &Life, positions: u32) -> u32 {
        if self.spills == 0 {
            self.slots.clear(positions);
        }
        let mut taken = 0;
        let mut i = life.first;
        while let Some(iv) = self.ivs.get(i as usize) {
            taken |= self.slots.over(iv.start, iv.end);
            i = iv.next;
        }
        let n = (!taken).trailing_zeros();
        if n == SHARED {
            self.spills = self.spills.max(SHARED) + 1;
            return self.spills - 1;
        }
        let mut i = life.first;
        while let Some(iv) = self.ivs.get(i as usize) {
            self.slots.take(iv.start, iv.end, 1 << n);
            i = iv.next;
        }
        self.spills = self.spills.max(n + 1);
        n
    }
}
