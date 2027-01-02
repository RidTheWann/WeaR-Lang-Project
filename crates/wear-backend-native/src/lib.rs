//! "Kilat": machine code for x86-64 Linux without a C compiler, an assembler or a linker.
//!
//! ```text
//! typed IR ──lower──▶ MIR ──ra, x64──▶ code of each function ──stub──▶ executable
//! ```
//!
//! * [`lower`]: decides where references are counted and turns every function into MIR
//! * [`mir`]: code with virtual registers; the contract between the parts
//! * [`ra`]: gives the virtual registers real ones
//! * [`x64`]: writes the instructions
//! * [`stub`]: the compiled runtime, an executable with room for a program, and the "linker" that fills it
//!
//! The semantics are those of `wear-backend-c`, whose analyses are used as they are. That backend is still
//! the one for optimised, debug and WebAssembly builds and for all other processors and systems.

pub mod mir;
pub mod ra;
pub mod rt;
pub mod stub;
pub mod x64;

use mir::{Fun, Sym};

/// A whole program before the instructions are written.
#[derive(Default)]
pub struct Module {
    pub funs: Vec<Fun>,
    /// Constants and global variables. Starts with the `wr_program` of `kilat.h`. Writable.
    pub data: Vec<u8>,
    /// Places in `data` (byte offsets) that get the address of a symbol as 64-bit number.
    pub pointers: Vec<(u32, Sym)>,
}

/// Machine code of one function. It can be placed at any address that is a multiple of 16.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Code {
    pub bytes: Vec<u8>,
    pub relocs: Vec<Reloc>,
}

/// Four bytes that depend on the address of a symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reloc {
    /// Offset in `Code::bytes`.
    pub at: u32,
    pub sym: Sym,
    pub add: i32,
    pub kind: RelocKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelocKind {
    /// `sym + add - address of the four bytes`
    Relative,
    /// `sym + add`, below 2 GiB
    Absolute,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Counts through the `wrk_checked_*` functions of the runtime, which find mistakes in the counting.
    pub checked: bool,
}
