//! x86-64 instructions.
//!
//! One walk over the blocks writes the code. Since every virtual register has one place for its whole life, each
//! instruction only depends on these places. The order in memory: blocks that run often, cold blocks, the rare paths of
//! single instructions ([`cold`]), constants.
//!
//! # The frame
//!
//! ```text
//! rsp ->  arguments of calls   registers saved around calls   spilled registers   slots
//!         callee-saved registers   return address   arguments on the stack
//! ```
//!
//! `rsp` stays where the start of the function puts it. Functions without calls on their usual way do not move it at
//! all, when 128 bytes are enough: nobody else writes to these bytes below `rsp`. Rare calls move `rsp` for a
//! moment; `Enc::moved` says how far it is from its normal place.
//!
//! r10, r11, xmm14 and xmm15 never hold a virtual register. They are free between two instructions.

mod asm;
mod branch;
mod call;
mod cold;
mod emit;
mod frame;
mod number;
mod view;

#[cfg(all(test, target_arch = "x86_64", target_os = "linux"))]
mod tests;

use crate::mir::*;
use crate::ra::{Const, Loc, Ra};
use crate::{Code, Options, System};
use asm::*;
use std::cell::RefCell;
use std::fmt::Write;

/// Memory that is used again for the next function.
#[derive(Default)]
struct Space {
    ra: Ra,
    asm: Asm,
    stubs: Vec<cold::Stub>,
    panics: Vec<(cold::Message, u32, Label)>,
    views: Vec<view::View>,
    slots: Vec<i32>,
    heads: Vec<bool>,
    copies: call::Copies,
}

thread_local! {
    static SPACE: RefCell<Space> = RefCell::default();
}

/// Machine code of a function.
pub fn compile(f: &Fun, o: &Options) -> Code {
    SPACE.with_borrow_mut(|s| {
        s.ra.allocate(f);
        encode(f, o, s, None)
    })
}

/// For debugging: where every register is, and which bytes belong to which instruction.
pub fn listing(f: &Fun, o: &Options) -> String {
    SPACE.with_borrow_mut(|s| {
        s.ra.allocate(f);
        let mut marks = vec![];
        let code = encode(f, o, s, Some(&mut marks));
        list(f, s, &code, &marks)
    })
}

/// Start of the code of an instruction: the block, the index in it, the place.
type Mark = (u32, u32, Pos);

fn encode<'a>(f: &'a Fun, o: &'a Options, s: &'a mut Space, marks: Option<&'a mut Vec<Mark>>) -> Code {
    s.asm.clear();
    s.stubs.clear();
    s.panics.clear();
    s.views.clear();
    let mut e = Enc {
        f,
        o,
        ra: &s.ra,
        a: &mut s.asm,
        stubs: &mut s.stubs,
        panics: &mut s.panics,
        views: &mut s.views,
        view: None,
        slots: &mut s.slots,
        heads: &mut s.heads,
        copies: &mut s.copies,
        frame: frame::Frame::default(),
        moved: 0,
        at: 0,
        cold: false,
        copying: false,
        flags: None,
        marks,
    };
    e.function();
    s.asm.finish()
}

struct Enc<'a> {
    f: &'a Fun,
    o: &'a Options,
    ra: &'a Ra,
    a: &'a mut Asm,
    /// Rare paths to write behind the blocks.
    stubs: &'a mut Vec<cold::Stub>,
    /// The ones that end the program, which can be shared: message, position in the source.
    panics: &'a mut Vec<(cold::Message, u32, Label)>,
    views: &'a mut Vec<view::View>,
    /// The innermost one that holds now.
    view: Option<usize>,
    /// Offsets of the slots.
    slots: &'a mut Vec<i32>,
    /// Blocks where a loop starts again.
    heads: &'a mut Vec<bool>,
    copies: &'a mut call::Copies,
    frame: frame::Frame,
    /// Bytes between `rsp` and its normal place.
    moved: i32,
    /// Number of the current instruction.
    at: u32,
    /// The current block is cold.
    cold: bool,
    /// A copy of a block is being written.
    copying: bool,
    /// The flags say how this register compares with 0, as long as nothing else was written.
    flags: Option<(Pos, Reg, W, bool)>,
    marks: Option<&'a mut Vec<Mark>>,
}

fn list(f: &Fun, s: &Space, code: &Code, marks: &[Mark]) -> String {
    let mut out = format!("fun {}: {} bytes\n", f.name, code.bytes.len());
    for (v, class) in f.regs.iter().enumerate() {
        let place = match s.ra.loc(V(v as u32)) {
            Loc::Reg(r) if *class == Class::Int => NAMES[r as usize].to_string(),
            Loc::Reg(r) => format!("xmm{r}"),
            l => format!("{l:?}"),
        };
        let _ = write!(out, "{}v{v}={place}", if v % 10 == 0 { "\n  " } else { " " });
    }
    out.push('\n');
    let mut block = u32::MAX;
    for (i, &(b, k, pos)) in marks.iter().enumerate() {
        if b != block {
            let _ = writeln!(out, "b{b}:");
            block = b;
        }
        let from = s.asm.place(pos) as usize;
        let to = marks.get(i + 1).map_or(code.bytes.len(), |m| s.asm.place(m.2) as usize);
        let hex: String = code.bytes[from..to].iter().map(|b| format!("{b:02x}")).collect();
        let b = &f.blocks[b as usize];
        let text = b.insts.get(k as usize).map_or_else(|| format!("{:?}", b.term), |i| format!("{i:?}"));
        let _ = writeln!(out, "  {from:5x}  {text}\n         {hex}");
    }
    out
}

const NAMES: [&str; 16] =
    ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
