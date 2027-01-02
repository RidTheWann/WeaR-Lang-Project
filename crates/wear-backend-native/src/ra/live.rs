//! Second step: where every register is live.
//!
//! Most registers are written and read in one block only. The others are the *globals*; sets of them are solved
//! for the starts of the blocks. Then one walk from the last instruction to the first finds the intervals, and
//! sums up what the later decisions need.

use super::scan::*;
use super::*;

/// Instructions that follow each other, up to an `Exit` or the end of the block.
pub struct Seg {
    /// Where the `Exit` at its end goes, or `NOWHERE`.
    pub exit: u32,
}

/// A part of a list that is sorted by position.
#[derive(Clone, Copy)]
pub struct Interval {
    pub start: u32,
    pub end: u32,
    pub next: u32,
}

#[derive(Clone, Copy)]
pub struct Life {
    /// End of the interval that is being found, 0: not live.
    open: u32,
    pub first: u32,
    /// Length of all intervals. Cold blocks count less.
    pub length: u32,
    pub hint: u32,
    pub last_hint: u32,
    /// The register that stands for this one. Itself if it was not joined with another.
    pub same_as: u32,
    /// Instructions in its life that destroy rax and rdx.
    pub fixed: u32,
    /// What it costs to have no register.
    pub weight: i64,
    /// What it costs to save it around the calls in its life.
    pub calls: u64,
    /// What it costs to have it in rcx.
    pub shifts: u64,
}

/// Sums over the instructions that the walk has passed.
#[derive(Clone, Copy, Default)]
pub struct Later {
    calls: u64,
    shifts: u64,
    fixed: u32,
}

impl Default for Life {
    fn default() -> Life {
        Life {
            open: 0,
            first: NIL,
            length: 0,
            hint: NIL,
            last_hint: NIL,
            same_as: NIL,
            fixed: 0,
            weight: 0,
            calls: 0,
            shifts: 0,
        }
    }
}

/// Cold blocks are long and rarely in the way of anything.
const COLD_LENGTH: u32 = 8;
/// Registers with more intervals are only joined when it is found out quickly that it is possible.
const PATIENCE: usize = 400;

impl Ra {
    /// Fills `live_in`.
    pub(super) fn liveness(&mut self) {
        let words = self.globals.len().div_ceil(64);
        self.words = words;
        self.live_in.clear();
        self.live_in.resize(self.first.len() * words, 0);
        if words == 0 {
            return;
        }
        for set in [&mut self.gen, &mut self.kill] {
            set.clear();
            set.resize(self.segs.len() * words, 0);
        }
        for &(v, event) in &self.events {
            let Some(g) = self.vars[v as usize].global.checked_sub(1) else { continue };
            let word = (event >> 1) as usize - 1;
            let set = if event & 1 != 0 { &mut self.kill } else { &mut self.gen };
            set[word * words + g as usize / 64] |= 1 << (g % 64);
        }
        let mut live = std::mem::take(&mut self.scratch);
        loop {
            let mut changed = false;
            for k in (0..self.order.len()).rev() {
                self.live_out(k, &mut live);
                for s in (self.seg_at[k] as usize..self.seg_at[k + 1] as usize).rev() {
                    let exit = self.segs[s].exit;
                    for w in 0..words {
                        if exit != NOWHERE {
                            live[w] |= self.live_in[exit as usize * words + w];
                        }
                        live[w] = self.gen[s * words + w] | live[w] & !self.kill[s * words + w];
                    }
                }
                let to = self.order[k] as usize * words;
                let to = &mut self.live_in[to..to + words];
                if *to != live[..] {
                    to.copy_from_slice(&live);
                    changed = true;
                }
            }
            if !changed || !self.loops {
                break;
            }
        }
        self.scratch = live;
    }

    /// What is live after the block at place `k` of the order.
    fn live_out(&self, k: usize, live: &mut Vec<u64>) {
        live.clear();
        live.resize(self.words, 0);
        for &s in self.succs[k].iter().filter(|s| **s != NOWHERE) {
            let from = s as usize * self.words;
            for (a, b) in live.iter_mut().zip(&self.live_in[from..from + self.words]) {
                *a |= b;
            }
        }
    }

    /// Walks backwards over the instructions: finds the intervals, and results that nobody needs.
    pub(super) fn intervals(&mut self) {
        self.ivs.clear();
        self.later = Later::default();
        let mut live = std::mem::take(&mut self.scratch);
        let mut end = self.count();
        for k in (0..self.order.len()).rev() {
            let b = self.order[k] as usize;
            // What changes between the end of this block and the start of the one that is written behind it.
            self.live_out(k, &mut live);
            for w in 0..self.words {
                let next = self.order.get(k + 1).map_or(0, |n| self.live_in[*n as usize * self.words + w]);
                self.each(w, next & !live[w], |ra, v| ra.close(v, 2 * end));
                self.each(w, live[w] & !next, |ra, v| ra.open(v, 2 * end));
            }
            let mut seg = self.seg_at[k + 1] as usize - 1;
            let freq = self.freq[b];
            for i in (self.first[b]..end).rev() {
                if self.info[i as usize] & EXIT != 0 {
                    seg -= 1;
                    let from = self.segs[seg].exit as usize * self.words;
                    for w in 0..self.words {
                        self.each(w, self.live_in[from + w], |ra, v| ra.open(v, 2 * i + 1));
                    }
                }
                self.step(i, freq);
            }
            end = self.first[b];
        }
        self.scratch = live;
        self.step(0, ONCE);
        // Registers that are read without being written on some way.
        for w in 0..self.words {
            self.each(w, self.live_in[self.order[0] as usize * self.words + w], |ra, v| {
                if ra.lives[v as usize].open != 0 {
                    ra.close(v, 0);
                }
            });
        }
    }

    /// Calls `f` for the registers of a word of a set.
    #[inline]
    fn each(&mut self, word: usize, mut bits: u64, mut f: impl FnMut(&mut Ra, u32)) {
        while bits != 0 {
            let v = self.globals[word * 64 + bits.trailing_zeros() as usize].0;
            f(self, v);
            bits &= bits - 1;
        }
    }

    /// The register is live up to `end`, seen from behind.
    #[inline]
    fn open(&mut self, v: u32, end: u32) {
        let life = &mut self.lives[v as usize];
        if life.open == 0 {
            life.calls = life.calls.wrapping_sub(self.later.calls);
            life.shifts = life.shifts.wrapping_sub(self.later.shifts);
            life.fixed = life.fixed.wrapping_sub(self.later.fixed);
        }
        life.open = life.open.max(end);
    }

    /// The register gets its value at `start`.
    #[inline]
    fn close(&mut self, v: u32, start: u32) {
        let life = &mut self.lives[v as usize];
        life.calls = life.calls.wrapping_add(self.later.calls);
        life.shifts = life.shifts.wrapping_add(self.later.shifts);
        life.fixed = life.fixed.wrapping_add(self.later.fixed);
        let end = std::mem::take(&mut life.open);
        self.add_interval(v, start, end);
    }

    #[inline]
    fn add_interval(&mut self, v: u32, start: u32, end: u32) {
        let life = &mut self.lives[v as usize];
        if let Some(first) = self.ivs.get_mut(life.first as usize) {
            if first.start <= end {
                life.length += first.start - start;
                first.start = start;
                return;
            }
        }
        // The cold blocks come last, so there are two cases and one that is mixed.
        life.length += if end <= self.cold_from {
            end - start
        } else {
            let hot = self.cold_from.max(start);
            hot - start + (end - hot).div_ceil(COLD_LENGTH)
        };
        self.ivs.push(Interval { start, end, next: life.first });
        life.first = self.ivs.len() as u32 - 1;
    }

    /// What it costs to read a register that has no register.
    fn cost(&self, v: u32, op: u32) -> i64 {
        let known = self.vars[v as usize].known;
        let cost = if known == 0 {
            LOAD + (op & MEM == 0) as u32
        } else {
            match self.consts[known as usize - 1].1 {
                Const::Int(n) => match i32::try_from(n) {
                    Ok(_) if op & (IMM | ADDRESS) != 0 => 0,
                    Ok(_) => COPY,
                    Err(_) => COPY + 1,
                },
                Const::Float(0, _) => COPY,
                Const::Float(..) => LOAD - 1 + (op & MEM == 0) as u32,
                Const::Addr(_) if op & ADDRESS != 0 => 0,
                Const::Addr(_) => COPY,
            }
        };
        cost as i64
    }

    fn step(&mut self, i: u32, freq: u32) {
        let info = self.info[i as usize];
        if info & GONE != 0 {
            return;
        }
        let (from, to) = (self.ops_at[i as usize] as usize, self.ops_at[i as usize + 1] as usize);
        let at = 2 * i;
        let mut n = to;
        while n > from && self.ops[n - 1] & DEF != 0 {
            n -= 1;
            let v = self.ops[n] & NUMBER;
            if self.lives[v as usize].open == 0 {
                if info & PURE != 0 {
                    self.info[i as usize] |= GONE;
                    return self.forget(from, n, at);
                }
                // The register is overwritten, but only for a moment.
                if self.vars[v as usize].uses != 0 {
                    self.add_interval(v, at + 1, at + 2);
                }
            } else {
                self.close(v, at + 1);
            }
            let cost = match self.vars[v as usize].known {
                0 => STORE as i64,
                // It is only computed here if it has a register.
                k => match self.consts[k as usize - 1].1 {
                    Const::Float(bits, _) if bits != 0 => -(LOAD as i64),
                    _ => -(COPY as i64),
                },
            };
            self.lives[v as usize].weight += cost * freq as i64;
        }
        // Everything that is open now lives across the instruction, and so do the operands that are needed late.
        if info & (CALL | FIXED) != 0 {
            self.reads(from, n, at, freq, LATE);
            if info & CALL != 0 {
                self.later.calls += (LOAD + STORE) as u64 * freq as u64;
            } else {
                self.later.fixed += 1;
            }
        }
        self.reads(from, n, at, freq, 0);
        if info & COUNT != 0 {
            self.later.shifts += 2 * COPY as u64 * freq as u64;
        }
    }

    /// Notes the operands. With `only`, those with this bit are made live, but not counted.
    fn reads(&mut self, from: usize, to: usize, at: u32, freq: u32, only: u32) {
        for n in from..to {
            let op = self.ops[n];
            let v = op & NUMBER;
            if self.vars[v as usize].fold != 0 {
                let first = self.info[at as usize / 2] & LOADS != 0;
                if !first {
                    // The memory may be read after the result was written.
                    self.inside(v, at + 2, freq, only == 0);
                } else if only == 0 {
                    self.inside(v, at + 1, freq, true);
                }
                continue;
            }
            if only == 0 {
                self.lives[v as usize].weight += self.cost(v, op) * freq as i64;
            } else if op & only == 0 {
                continue;
            }
            self.open(v, at + 1 + (op & LATE != 0) as u32);
        }
    }

    /// The operands of the instruction that writes `v` and became part of another one. They are live up to `end`.
    fn inside(&mut self, v: u32, end: u32, freq: u32, count: bool) {
        let inst = self.vars[v as usize].def_at as usize;
        for n in self.ops_at[inst] as usize..self.ops_at[inst + 1] as usize - 1 {
            let op = self.ops[n];
            let v = op & NUMBER;
            if self.vars[v as usize].fold != 0 {
                self.inside(v, end, freq, count);
                continue;
            }
            self.open(v, end);
            if count {
                self.lives[v as usize].weight += self.cost(v, op) * freq as i64;
            }
        }
    }

    /// The operands of an instruction that is left out. Globals stay live, as `live_in` says.
    fn forget(&mut self, from: usize, to: usize, at: u32) {
        for n in from..to {
            let v = self.ops[n] & NUMBER;
            let var = self.vars[v as usize];
            if var.fold != 0 {
                let inst = var.def_at as usize;
                self.forget(self.ops_at[inst] as usize, self.ops_at[inst + 1] as usize - 1, at);
            } else if var.global != 0 {
                self.open(v, at + 1);
            }
        }
    }

    // ------------------------------------------------------------- copies

    /// The register that stands for `v`.
    pub(super) fn find(&mut self, v: u32) -> u32 {
        let mut top = v;
        while self.lives[top as usize].same_as != NIL {
            top = self.lives[top as usize].same_as;
        }
        let mut v = v;
        while v != top {
            v = std::mem::replace(&mut self.lives[v as usize].same_as, top);
        }
        top
    }

    /// Joins the two sides of a copy when they are never live at the same time.
    pub(super) fn coalesce(&mut self) {
        for i in 0..self.moves.len() {
            let (d, s, freq) = self.moves[i];
            // A constant is written instead of being copied.
            if self.vars[s.0 as usize].known != 0 {
                continue;
            }
            let (a, b) = (self.find(d.0), self.find(s.0));
            let dead = |v: u32| self.lives[v as usize].first == NIL;
            if a == b || dead(a) || dead(b) || self.overlap(a, b) {
                continue;
            }
            self.join(a, b);
            self.lives[a as usize].weight -= (LOAD + STORE) as i64 * freq as i64;
        }
    }

    fn overlap(&self, a: u32, b: u32) -> bool {
        let (mut a, mut b) = (self.lives[a as usize].first, self.lives[b as usize].first);
        for _ in 0..PATIENCE {
            if a == NIL || b == NIL {
                return false;
            }
            let (x, y) = (&self.ivs[a as usize], &self.ivs[b as usize]);
            if x.end <= y.start {
                a = x.next;
            } else if y.end <= x.start {
                b = y.next;
            } else {
                return true;
            }
        }
        true
    }

    /// `b` becomes a part of `a`.
    fn join(&mut self, a: u32, b: u32) {
        let other = self.lives[b as usize];
        let life = &mut self.lives[a as usize];
        life.length += other.length;
        life.weight += other.weight;
        life.calls = life.calls.wrapping_add(other.calls);
        life.shifts = life.shifts.wrapping_add(other.shifts);
        life.fixed = life.fixed.wrapping_add(other.fixed);
        if life.hint == NIL {
            (life.hint, life.last_hint) = (other.hint, other.last_hint);
        } else if other.hint != NIL {
            self.hints[life.last_hint as usize].next = other.hint;
            life.last_hint = other.last_hint;
        }
        // Merges the two lists; intervals that touch become one.
        let (mut x, mut y) = (life.first, other.first);
        let mut last = NIL;
        while x != NIL || y != NIL {
            let first = y == NIL || x != NIL && self.ivs[x as usize].start < self.ivs[y as usize].start;
            let n = if first { &mut x } else { &mut y };
            let at = *n;
            let iv = self.ivs[at as usize];
            *n = iv.next;
            match self.ivs.get_mut(last as usize) {
                Some(l) if l.end == iv.start => l.end = iv.end,
                Some(l) => {
                    l.next = at;
                    last = at;
                }
                None => {
                    self.lives[a as usize].first = at;
                    last = at;
                }
            }
        }
        self.ivs[last as usize].next = NIL;
        self.lives[b as usize].same_as = a;
    }
}
