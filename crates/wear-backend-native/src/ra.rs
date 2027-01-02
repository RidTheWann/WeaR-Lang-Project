//! Register allocation.
//!
//! Every virtual register gets *one* place for its whole life: a register, eight bytes in the frame, or nothing
//! when it is a constant that is cheaper to compute again. So no code is needed where blocks meet, and a block
//! can be written twice. The steps:
//!
//! 1. [`scan`]: the order of the blocks, how often each one runs, and what every instruction reads and writes as
//!    flat lists, so that the later steps do not look at the instructions again. Finds work that the only user of a
//!    result can do itself, mostly loads (`add rax, [rbx]`).
//! 2. [`live`]: which registers are live where, as lists of intervals with holes. Results that nobody reads disappear.
//!    Copies whose two sides never live at the same time become one register.
//! 3. [`assign`]: one after the other takes the cheapest free register, or a place in the frame. Long lives choose
//!    first, because short ones can then follow them and save copies. If that leaves somebody without a register, all
//!    choose again by weight: reads and writes, times their frequency, divided by the length of the life.
//!
//! # Positions
//!
//! Instruction `i` reads at position `2 * i` and writes at `2 * i + 1`. An interval includes its start and not
//! its end. So a result can share a register with an operand whose life ends there. An operand that is needed after
//! something was written is read "late", at `2 * i + 1`. Number 0 is not an instruction: it stands for the
//! parameters, which arrive there.
//!
//! # Calls
//!
//! A value that lives across a call may still sit in a register that the call destroys. Then the encoder saves it
//! around the call, which costs as much as the call is frequent. A call in a cold block costs nothing. That way a
//! value that is used in a loop has a register in spite of a call in front of the loop, also when it is a float,
//! for which no register survives a call.

mod assign;
mod live;
mod scan;

use crate::mir::*;
use std::cell::Cell;

/// A set of registers: bit `r` for an integer register, bit `16 + x` for a float register.
pub type Set = u32;

pub const fn int(r: u8) -> Set {
    1 << r
}

pub const fn float(x: u8) -> Set {
    1 << (16 + x)
}

const RAX: u8 = 0;
const RCX: u8 = 1;
const RDX: u8 = 2;

/// rax rcx rdx rsi rdi r8 r9 r10 r11
const CALLER_INTS: Set = 0x0fc7;
/// Registers that calls destroy.
pub const CALLER_SAVED: Set = 0xffff_0000 | CALLER_INTS;
/// r10, r11, xmm14 and xmm15 belong to the encoder, rsp is the stack.
const ALL_INTS: Set = 0xffff & !(int(4) | int(10) | int(11));
const ALL_FLOATS: Set = 0x3fff_0000;

/// Integer arguments, in order.
pub const INT_ARGS: [u8; 6] = [7, 6, 2, 1, 8, 9];
/// Integer results, in order.
pub const INT_RETS: [u8; MAX_INT_RETS] = [0, 2, 1, 6, 7, 8];
/// Floats arrive and return in `xmm0` to `xmm7`.
pub const FLOAT_ARGS: usize = 8;

/// Where a virtual register is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Loc {
    /// Nobody reads it.
    #[default]
    None,
    /// Number of the register in its class.
    Reg(u8),
    /// Number of a place of 8 bytes in the frame.
    Spill(u32),
    /// Computed again at every use, see [`Ra::known`].
    Const,
    /// The only user does the work of the instruction that writes it: index in [`Ra::folds`].
    Fold(u32),
}

/// A value that can be computed anywhere.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Const {
    Int(i64),
    /// The bits, in the lower half for `F32`.
    Float(u64, F),
    /// Address of a symbol or of a slot.
    Addr(Addr),
}

/// The number of an instruction that does not exist.
pub const NOWHERE: u32 = u32::MAX;

/// Result and workspace; reused for many functions.
#[derive(Default)]
pub struct Ra {
    // ------------------------------------------------ order of the blocks
    /// Blocks that are written, hot ones first.
    pub order: Vec<u32>,
    /// By block: the number of its first instruction. The terminator has a number too.
    pub first: Vec<u32>,
    /// By block: where a jump to it really goes, because empty blocks are skipped.
    pub forward: Vec<u32>,
    /// By block: how often it runs compared with the function (64).
    pub freq: Vec<u32>,
    /// By place in `order`: the blocks after it, or `NOWHERE`.
    succs: Vec<[u32; 2]>,
    /// The first position in a cold block.
    cold_from: u32,
    /// Some way goes back in the order.
    loops: bool,
    todo: Vec<u32>,

    // ------------------------------------------------------ instructions
    /// By instruction: bits, see [`scan`].
    info: Vec<u16>,
    /// By instruction: its first operand in `ops`.
    ops_at: Vec<u32>,
    ops: Vec<u32>,
    vars: Vec<scan::Var>,
    loads: Vec<scan::LoadAt>,
    /// Stores of registers, and registers that are compared with 0: the number of the instruction, its block.
    stores: Vec<(V, u32, u32)>,
    tests: Vec<(V, u32, u32)>,
    moves: Vec<(V, V, u32)>,
    hints: Vec<Hint>,
    consts: Vec<(V, Const)>,
    /// Instructions that became part of another one: block and index in it.
    pub folds: Vec<(u32, u32)>,
    /// Calls on the usual way through the function.
    pub calls: Vec<HotCall>,
    /// The function ends with a call somewhere.
    pub tail_call: bool,

    // ---------------------------------------------------------- liveness
    /// Runs of instructions without a way out in the middle.
    segs: Vec<live::Seg>,
    /// By place in `order`: its first segment.
    seg_at: Vec<u32>,
    events: Vec<(u32, u32)>,
    globals: Vec<V>,
    words: usize,
    gen: Vec<u64>,
    kill: Vec<u64>,
    live_in: Vec<u64>,
    scratch: Vec<u64>,
    lives: Vec<live::Life>,
    ivs: Vec<live::Interval>,
    /// What is behind the current position of the walk: the cost of the calls, that of the shifts, and the number of
    /// instructions with fixed registers.
    later: live::Later,

    // ------------------------------------------------------------ result
    queue: Vec<u64>,
    regs: assign::Busy,
    slots: assign::Busy,
    locs: Vec<Cell<Loc>>,
    /// Registers of the caller that the function changes.
    pub callee_saved: Set,
    /// Places in the frame.
    pub spills: u32,
    /// Chooses registers at random, to test the encoder.
    #[cfg(test)]
    pub chaos: u64,
}

pub struct HotCall {
    /// Number of the instruction.
    pub at: u32,
    /// Arguments that do not fit in registers.
    pub stack: u32,
}

/// A register that would save a copy.
#[derive(Clone, Copy)]
struct Hint {
    next: u32,
    /// A virtual register, or `REAL` and a real one.
    to: u32,
    weight: u32,
}

const REAL: u32 = 1 << 31;
const NIL: u32 = u32::MAX;

// What things cost, as multiples of the frequency.
const LOAD: u32 = 4;
const STORE: u32 = 4;
const COPY: u32 = 2;
/// How often the start of a function runs.
const ONCE: u32 = 64;

impl Ra {
    pub fn allocate(&mut self, f: &Fun) {
        self.scan(f);
        self.liveness();
        self.intervals();
        self.coalesce();
        self.assign(f);
    }

    /// Number of the instructions, with that of the parameters.
    pub fn count(&self) -> u32 {
        self.info.len() as u32
    }

    #[inline]
    pub fn loc(&self, v: V) -> Loc {
        self.locs[v.0 as usize].get()
    }

    /// For the encoder, which knows better for some instructions.
    pub fn set_loc(&self, v: V, l: Loc) {
        self.locs[v.0 as usize].set(l);
    }

    /// The value of a register that is a constant, whether it has a place or not.
    #[inline]
    pub fn known(&self, v: V) -> Option<Const> {
        match self.vars[v.0 as usize].known {
            0 => None,
            n => Some(self.consts[n as usize - 1].1),
        }
    }

    /// Nobody needs the result, or another instruction does the work.
    #[inline]
    pub fn is_gone(&self, inst: u32) -> bool {
        self.info[inst as usize] & scan::GONE != 0
    }

    /// The last instruction that reads `v`, if `v` is written once and only read in the same block.
    pub fn last_read(&self, v: V) -> Option<u32> {
        let var = &self.vars[v.0 as usize];
        if var.defs != 1 || var.global != 0 {
            return None;
        }
        let (mut i, mut last) = (var.def_at, var.use_at);
        while i < last {
            i += 1;
            let ops = self.ops(i);
            if self.is_gone(i) && ops.iter().any(|op| op & scan::NUMBER == v.0) {
                // It may have become part of a later one.
                let result = ops[ops.len() - 1] & scan::NUMBER;
                let var = &self.vars[result as usize];
                if var.fold != 0 {
                    last = last.max(self.last_read(V(result))?);
                }
            }
        }
        Some(last)
    }

    /// Registers whose values are needed before and after an instruction. Results of the instruction can be among
    /// them when they share a register with an operand.
    pub fn across(&self, inst: u32) -> Set {
        self.regs.at(2 * inst) & self.regs.at(2 * inst + 1)
    }
}
