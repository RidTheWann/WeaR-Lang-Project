//! Bytes of x86-64 instructions.
//!
//! Jumps are not written at once: the buffer only gets a *gap*, a place where a jump or an alignment belongs.
//! When the function is complete, [`Asm::finish`] chooses the shortest form of each jump and puts everything
//! together. Positions are therefore pairs: bytes written before, and gaps before.

use crate::mir::{Kind, Sym, F, W};
use crate::{Code, Reloc, RelocKind};

/// Number of a register, as the processor counts.
pub type Reg = u8;

pub const RAX: Reg = 0;
pub const RCX: Reg = 1;
pub const RDX: Reg = 2;
pub const RSP: Reg = 4;
pub const RBP: Reg = 5;
pub const RSI: Reg = 6;
pub const RDI: Reg = 7;
pub const R10: Reg = 10;
pub const R11: Reg = 11;
pub const XMM14: Reg = 14;
pub const XMM15: Reg = 15;
/// No base or no index.
pub const NONE: Reg = 16;

/// Where the program's data lies, see `kilat.h`.
const DATA_BASE: i64 = 0x3000_0000;

/// What the address of a memory operand depends on besides registers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fix {
    None,
    /// The address of a symbol that the linker knows is added.
    Sym(Sym),
    /// A constant of this function, without base and index.
    Pool(u32),
}

/// A memory operand: `base + (index << scale) + disp`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct M {
    pub base: Reg,
    pub index: Reg,
    pub scale: u8,
    pub disp: i32,
    pub fix: Fix,
}

impl M {
    pub fn at(base: Reg, disp: i32) -> M {
        M { base, index: NONE, scale: 0, disp, fix: Fix::None }
    }

    /// A symbol, whose address is a constant for data and for `Abs`.
    pub fn sym(s: Sym, disp: i32) -> M {
        let (disp, fix) = match fixed_address(s) {
            Some(a) => ((a + disp as i64) as i32, Fix::None),
            None => (disp, Fix::Sym(s)),
        };
        M { base: NONE, index: NONE, scale: 0, disp, fix }
    }

    fn pool(at: u32) -> M {
        M { base: NONE, index: NONE, scale: 0, disp: 0, fix: Fix::Pool(at) }
    }

    pub fn uses(&self, r: Reg) -> bool {
        self.base == r || self.index == r
    }
}

/// The address of symbols that do not need the linker.
pub fn fixed_address(s: Sym) -> Option<i64> {
    match s {
        Sym::Data(n) => Some(DATA_BASE + n as i64),
        Sym::Abs(a) => Some(a as i64),
        Sym::Fun(_) | Sym::Rt(_) => None,
    }
}

/// A register or memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rm {
    R(Reg),
    M(M),
}

// An opcode with everything that belongs to it. The low byte is the opcode itself.
const OF: u32 = 1 << 8; // 0f ..
const OF3A: u32 = 2 << 8; // 0f 3a ..
const P66: u32 = 1 << 10;
const PF3: u32 = 2 << 10;
const PF2: u32 = 3 << 10;
const REXW: u32 = 1 << 12;
/// The register operand is a byte: `sil` and its neighbours need an empty REX prefix.
const REG8: u32 = 1 << 13;
/// The same for the other operand when it is a register.
const RM8: u32 = 1 << 14;

fn wide(w: W) -> u32 {
    if w == W::W64 { REXW } else { 0 }
}

/// `ss` or `sd` instructions.
fn scalar(w: F) -> u32 {
    OF | if w == F::F64 { PF2 } else { PF3 }
}

/// The eight operations with the same encodings: number of the group.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Alu {
    Add = 0,
    Or = 1,
    And = 4,
    Sub = 5,
    Xor = 6,
    Cmp = 7,
}

/// Operations of the groups f7 and d3.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Un {
    Not = 2,
    Neg = 3,
    Mul = 4,
    Imul = 5,
    Div = 6,
    Idiv = 7,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Sh {
    Shl = 4,
    Shr = 5,
    Sar = 7,
}

/// Scalar float operations with two operands; the value is the opcode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Sse {
    Sqrt = 0x51,
    Add = 0x58,
    Mul = 0x59,
    Sub = 0x5c,
    Min = 0x5d,
    Div = 0x5e,
    Max = 0x5f,
}

/// Operations on all bits of a float register; the value is the opcode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Bits {
    And = 0x54,
    Xor = 0x57,
}

/// Conditions of the processor, as they are encoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum C {
    O = 0,
    B = 2,
    Ae = 3,
    E = 4,
    Ne = 5,
    Be = 6,
    A = 7,
    S = 8,
    Ns = 9,
    P = 10,
    Np = 11,
    L = 12,
    Ge = 13,
    Le = 14,
    G = 15,
}

impl C {
    pub fn negate(self) -> C {
        match self {
            C::O => unreachable!("only tested for overflow"),
            C::B => C::Ae,
            C::Ae => C::B,
            C::E => C::Ne,
            C::Ne => C::E,
            C::Be => C::A,
            C::A => C::Be,
            C::S => C::Ns,
            C::Ns => C::S,
            C::P => C::Np,
            C::Np => C::P,
            C::L => C::Ge,
            C::Ge => C::L,
            C::Le => C::G,
            C::G => C::Le,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Label(pub u32);

/// A position in the buffer.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Pos {
    at: u32,
    gaps: u32,
}

const UNBOUND: Pos = Pos { at: u32::MAX, gaps: u32::MAX };

/// Something whose length is known at the end.
#[derive(Clone, Copy, Debug)]
struct Gap {
    at: u32,
    /// Label, or the most bytes an alignment may take.
    to: u32,
    /// Condition, [`ALWAYS`] or [`ALIGN`].
    kind: u8,
    long: bool,
}

const ALWAYS: u8 = 16;
const ALIGN: u8 = 17;

struct RawReloc {
    pos: Pos,
    sym: Sym,
    add: i32,
    kind: RelocKind,
}

/// Four bytes that refer to a constant.
struct PoolRef {
    pos: Pos,
    to: u32,
    /// Bytes of the instruction after them.
    tail: u8,
}

// Kinds of constants, in the order in which they are placed; the upper bits of their number.
const POOL_SHIFT: u32 = 28;
const POOL16: u32 = 0;
const POOL8: u32 = 1;
const POOL4: u32 = 2;
const POOL1: u32 = 3;

#[derive(Default)]
pub struct Asm {
    buf: Vec<u8>,
    pos: usize,
    gaps: Vec<Gap>,
    labels: Vec<Pos>,
    relocs: Vec<RawReloc>,
    pool: [Vec<u8>; 4],
    pool_refs: Vec<PoolRef>,
    /// Bytes in front of every gap, filled by `finish`.
    before: Vec<u32>,
}

impl Asm {
    pub fn clear(&mut self) {
        self.pos = 0;
        self.gaps.clear();
        self.labels.clear();
        self.relocs.clear();
        self.pool.iter_mut().for_each(Vec::clear);
        self.pool_refs.clear();
    }

    // ------------------------------------------------------------- positions

    pub fn here(&self) -> Pos {
        Pos { at: self.pos as u32, gaps: self.gaps.len() as u32 }
    }

    pub fn label(&mut self) -> Label {
        self.labels.push(UNBOUND);
        Label(self.labels.len() as u32 - 1)
    }

    pub fn bind(&mut self, l: Label) {
        self.labels[l.0 as usize] = self.here();
    }

    fn gap(&mut self, kind: u8, to: u32) {
        self.gaps.push(Gap { at: self.pos as u32, to, kind, long: false });
    }

    pub fn jmp(&mut self, l: Label) {
        self.gap(ALWAYS, l.0);
    }

    pub fn jcc(&mut self, c: C, l: Label) {
        self.gap(c as u8, l.0);
    }

    /// The next instruction starts at a multiple of 16 unless that takes more than `most` bytes.
    pub fn align(&mut self, most: u32) {
        self.gap(ALIGN, most);
    }

    // ----------------------------------------------------------------- bytes

    /// Writes the low `n` bytes.
    #[inline]
    fn put(&mut self, code: u64, n: usize) {
        if self.pos + 8 > self.buf.len() {
            self.buf.resize(self.buf.len().max(2048) * 2, 0);
        }
        self.buf[self.pos..self.pos + 8].copy_from_slice(&code.to_le_bytes());
        self.pos += n;
    }

    fn imm(&mut self, v: i32, bytes: usize) {
        self.put(v as u32 as u64, bytes);
    }

    fn reloc(&mut self, sym: Sym, add: i32, kind: RelocKind) {
        self.relocs.push(RawReloc { pos: self.here(), sym, add, kind });
        self.put(0, 4);
    }

    /// Prefixes and opcode. Returns the bytes and their number times 8.
    #[inline]
    fn opcode(op: u32, rex: u32) -> (u64, u32) {
        let (mut code, mut n) = (0u64, 0);
        let prefix = op >> 10 & 3;
        if prefix != 0 {
            code = [0, 0x66, 0xf3, 0xf2][prefix as usize];
            n = 8;
        }
        if rex != 0 {
            code |= (0x40 | rex as u64 & 0xf) << n;
            n += 8;
        }
        if op & (OF | OF3A) != 0 {
            code |= 0x0f << n;
            n += 8;
            if op & OF3A != 0 {
                code |= 0x3a << n;
                n += 8;
            }
        }
        (code | ((op & 0xff) as u64) << n, n + 8)
    }

    /// The bits of the REX prefix for the operation and its register operand. Bit 4 asks for an empty prefix.
    #[inline]
    fn rex(op: u32, reg: Reg) -> u32 {
        let mut rex = (op >> 12 & 1) << 3 | (reg as u32 >> 3) << 2;
        if op & REG8 != 0 && reg >= 4 {
            rex |= 0x10;
        }
        rex
    }

    /// An instruction with two registers; the second one is the "r/m" operand.
    #[inline]
    fn rr(&mut self, op: u32, reg: Reg, rm: Reg) {
        let mut rex = Self::rex(op, reg) | rm as u32 >> 3;
        if op & RM8 != 0 && rm >= 4 {
            rex |= 0x10;
        }
        let (code, n) = Self::opcode(op, rex);
        let modrm = 0xc0 | (reg as u64 & 7) << 3 | rm as u64 & 7;
        self.put(code | modrm << n, n as usize / 8 + 1);
    }

    /// An instruction with a memory operand, which `tail` bytes of constants follow.
    fn rm(&mut self, op: u32, reg: Reg, m: &M, tail: u8) {
        let mut rex = Self::rex(op, reg);
        if m.base != NONE {
            rex |= m.base as u32 >> 3;
        }
        if m.index != NONE {
            rex |= (m.index as u32 >> 3) << 1;
        }
        let (mut code, mut n) = Self::opcode(op, rex);
        let field = (reg as u64 & 7) << 3;
        if m.base == NONE && m.index == NONE && m.fix != Fix::None {
            // Relative to the instruction pointer.
            self.put(code | (field | 5) << n, n as usize / 8 + 1);
            match m.fix {
                Fix::Sym(s) => self.reloc(s, m.disp - 4 - tail as i32, RelocKind::Relative),
                Fix::Pool(to) => {
                    self.pool_refs.push(PoolRef { pos: self.here(), to, tail });
                    self.put(0, 4);
                }
                Fix::None => unreachable!(),
            }
            return;
        }
        let long = m.base == NONE || m.fix != Fix::None || i8::try_from(m.disp).is_err();
        let mode = if m.base == NONE || m.disp == 0 && !long && m.base & 7 != RBP {
            0
        } else if long {
            0x80
        } else {
            0x40
        };
        if m.index != NONE || m.base == NONE || m.base & 7 == RSP {
            let index = if m.index == NONE { RSP } else { m.index & 7 };
            let base = if m.base == NONE { RBP } else { m.base & 7 };
            code |= (mode | field | 4) << n;
            code |= ((m.scale << 6 | index << 3 | base) as u64) << (n + 8);
            n += 16;
        } else {
            code |= (mode | field | m.base as u64 & 7) << n;
            n += 8;
        }
        if mode == 0x40 {
            code |= (m.disp as u8 as u64) << n;
            n += 8;
        }
        self.put(code, n as usize / 8);
        if let Fix::Sym(s) = m.fix {
            self.reloc(s, m.disp, RelocKind::Absolute);
        } else if long {
            self.imm(m.disp, 4);
        }
    }

    #[inline]
    fn rx(&mut self, op: u32, reg: Reg, rm: &Rm) {
        match rm {
            Rm::R(r) => self.rr(op, reg, *r),
            Rm::M(m) => self.rm(op, reg, m, 0),
        }
    }

    /// An instruction without operands, or whose register is part of the opcode.
    fn plain(&mut self, op: u32, r: Reg) {
        let (code, n) = Self::opcode(op | r as u32 & 7, (op >> 12 & 1) << 3 | r as u32 >> 3);
        self.put(code, n as usize / 8);
    }

    // ------------------------------------------------------------- integers

    /// Nothing is written for a copy to itself, unless it clears the upper half.
    pub fn mov(&mut self, w: W, d: Reg, s: Reg) {
        if d != s || w == W::W32 {
            self.rr(wide(w) | 0x89, s, d);
        }
    }

    /// Leaves the flags alone.
    pub fn mov_i(&mut self, d: Reg, v: i64) {
        if let Ok(v) = u32::try_from(v) {
            self.plain(0xb8, d);
            self.imm(v as i32, 4);
        } else if let Ok(v) = i32::try_from(v) {
            self.rr(REXW | 0xc7, 0, d);
            self.imm(v, 4);
        } else {
            self.plain(REXW | 0xb8, d);
            self.put(v as u64, 8);
        }
    }

    /// Changes the flags.
    pub fn clear_reg(&mut self, d: Reg) {
        self.rr(0x33, d, d);
    }

    /// The address of a symbol. Leaves the flags alone.
    pub fn mov_sym(&mut self, d: Reg, s: Sym, disp: i32) {
        match fixed_address(s) {
            Some(a) => self.mov_i(d, a + disp as i64),
            None => {
                self.plain(0xb8, d);
                self.reloc(s, disp, RelocKind::Absolute);
            }
        }
    }

    pub fn lea(&mut self, w: W, d: Reg, m: &M) {
        match *m {
            M { base, index: NONE, disp: 0, fix: Fix::None, .. } if base != NONE => self.mov(w, d, base),
            _ => self.rm(wide(w) | 0x8d, d, m, 0),
        }
    }

    /// Loads an integer and extends it. The source may also be a register.
    pub fn load(&mut self, k: Kind, d: Reg, s: &Rm) {
        let op = match k {
            Kind::I8 => OF | REXW | RM8 | 0xbe,
            Kind::I16 => OF | REXW | 0xbf,
            Kind::I32 => REXW | 0x63,
            Kind::I64 => REXW | 0x8b,
            Kind::U8 => OF | RM8 | 0xb6,
            Kind::U16 => OF | 0xb7,
            Kind::U32 => 0x8b,
            Kind::F32 | Kind::F64 => unreachable!("floats are loaded with load_f"),
        };
        self.rx(op, d, s);
    }

    /// Stores the low bytes.
    pub fn store(&mut self, size: u32, m: &M, s: Reg) {
        let op = match size {
            1 => REG8 | 0x88,
            2 => P66 | 0x89,
            4 => 0x89,
            _ => REXW | 0x89,
        };
        self.rm(op, s, m, 0);
    }

    /// Stores the low bytes of a constant, which is sign extended for 8 bytes.
    pub fn store_i(&mut self, size: u32, m: &M, v: i32) {
        let op = match size {
            1 => 0xc6,
            2 => P66 | 0xc7,
            4 => 0xc7,
            _ => REXW | 0xc7,
        };
        let n = size.min(4) as u8;
        self.rm(op, 0, m, n);
        self.imm(v, n as usize);
    }

    /// Stores an address as 64-bit number.
    pub fn store_sym(&mut self, m: &M, s: Sym, disp: i32) {
        match fixed_address(s) {
            Some(a) => self.store_i(8, m, (a + disp as i64) as i32),
            None => {
                self.rm(REXW | 0xc7, 0, m, 4);
                self.reloc(s, disp, RelocKind::Absolute);
            }
        }
    }

    pub fn alu(&mut self, op: Alu, w: W, d: Reg, s: &Rm) {
        self.rx(wide(w) | (op as u32) << 3 | 3, d, s);
    }

    /// The left operand is in memory. Everything but `Cmp` changes it. 1, 4 or 8 bytes.
    pub fn alu_m(&mut self, op: Alu, size: u32, m: &M, s: Reg) {
        let op = (op as u32) << 3;
        let op = match size {
            1 => REG8 | op,
            4 => op | 1,
            _ => REXW | op | 1,
        };
        self.rm(op, s, m, 0);
    }

    pub fn alu_i(&mut self, op: Alu, w: W, d: Reg, v: i32) {
        if i8::try_from(v).is_ok() {
            self.rr(wide(w) | 0x83, op as Reg, d);
            self.imm(v, 1);
        } else if d == RAX {
            self.plain(wide(w) | (op as u32) << 3 | 5, 0);
            self.imm(v, 4);
        } else {
            self.rr(wide(w) | 0x81, op as Reg, d);
            self.imm(v, 4);
        }
    }

    /// The same with the left operand in memory: 1, 4 or 8 bytes.
    pub fn alu_mi(&mut self, op: Alu, size: u32, m: &M, v: i32) {
        let w = if size == 8 { REXW } else { 0 };
        let (code, n) = match size {
            1 => (0x80, 1),
            _ if i8::try_from(v).is_ok() => (w | 0x83, 1),
            _ => (w | 0x81, 4),
        };
        self.rm(code, op as Reg, m, n);
        self.imm(v, n as usize);
    }

    pub fn test(&mut self, w: W, a: Reg, b: &Rm) {
        self.rx(wide(w) | 0x85, a, b);
    }

    /// `test a, v`. For one byte `a` may be a register or memory.
    pub fn test_i(&mut self, size: u32, a: &Rm, v: i32) {
        let n = if size == 1 { 1 } else { 4 };
        let w = if size == 8 { REXW } else { 0 };
        let op = if size == 1 { RM8 | 0xf6 } else { w | 0xf7 };
        match a {
            Rm::R(RAX) => self.plain(if size == 1 { 0xa8 } else { w | 0xa9 }, 0),
            Rm::R(r) => self.rr(op, 0, *r),
            Rm::M(m) => self.rm(op, 0, m, n),
        }
        self.imm(v, n as usize);
    }

    pub fn imul(&mut self, w: W, d: Reg, s: &Rm) {
        self.rx(wide(w) | OF | 0xaf, d, s);
    }

    pub fn imul_i(&mut self, w: W, d: Reg, s: &Rm, v: i32) {
        let (op, n) = if i8::try_from(v).is_ok() { (0x6b, 1) } else { (0x69, 4) };
        match s {
            Rm::R(s) => self.rr(wide(w) | op, d, *s),
            Rm::M(m) => self.rm(wide(w) | op, d, m, n),
        }
        self.imm(v, n as usize);
    }

    /// Not and Neg change `d`; the others work on `rdx:rax`.
    pub fn unary(&mut self, op: Un, w: W, d: &Rm) {
        self.rx(wide(w) | 0xf7, op as Reg, d);
    }

    /// Extends the sign of `rax` to `rdx`.
    pub fn sign_to_rdx(&mut self, w: W) {
        self.plain(wide(w) | 0x99, 0);
    }

    /// By the constant `n`, at least 1 and less than the width.
    pub fn shift_i(&mut self, op: Sh, w: W, d: Reg, n: i32) {
        if n == 1 {
            return self.rr(wide(w) | 0xd1, op as Reg, d);
        }
        self.rr(wide(w) | 0xc1, op as Reg, d);
        self.imm(n, 1);
    }

    /// By `cl`.
    pub fn shift_cl(&mut self, op: Sh, w: W, d: Reg) {
        self.rr(wide(w) | 0xd3, op as Reg, d);
    }

    /// Sets the low byte of `d` to 0 or 1 and leaves the others.
    pub fn setcc(&mut self, c: C, d: Reg) {
        self.rr(OF | RM8 | 0x90 | c as u32, 0, d);
    }

    pub fn cmov(&mut self, c: C, d: Reg, s: &Rm) {
        self.rx(OF | REXW | 0x40 | c as u32, d, s);
    }

    pub fn xchg(&mut self, a: Reg, b: Reg) {
        self.rr(REXW | 0x87, a, b);
    }

    // ------------------------------------------------------- stack and calls

    pub fn push(&mut self, r: Reg) {
        self.plain(0x50, r);
    }

    pub fn pop(&mut self, r: Reg) {
        self.plain(0x58, r);
    }

    pub fn ret(&mut self) {
        self.plain(0xc3, 0);
    }

    pub fn call_sym(&mut self, s: Sym) {
        self.put(0xe8, 1);
        self.reloc(s, -4, RelocKind::Relative);
    }

    pub fn jmp_sym(&mut self, s: Sym) {
        self.put(0xe9, 1);
        self.reloc(s, -4, RelocKind::Relative);
    }

    pub fn call(&mut self, to: &Rm) {
        self.rx(0xff, 2, to);
    }

    pub fn jmp_to(&mut self, to: Reg) {
        self.rr(0xff, 4, to);
    }

    // --------------------------------------------------------------- floats

    /// Copies the whole register. Nothing is written for a copy to itself.
    pub fn mov_f(&mut self, d: Reg, s: Reg) {
        if d != s {
            self.rr(OF | 0x28, d, s);
        }
    }

    pub fn clear_f(&mut self, d: Reg) {
        self.rr(OF | 0x57, d, d);
    }

    pub fn load_f(&mut self, w: F, d: Reg, m: &M) {
        self.rm(scalar(w) | 0x10, d, m, 0);
    }

    pub fn store_f(&mut self, w: F, m: &M, s: Reg) {
        self.rm(scalar(w) | 0x11, s, m, 0);
    }

    pub fn sse(&mut self, op: Sse, w: F, d: Reg, s: &Rm) {
        self.rx(scalar(w) | op as u32, d, s);
    }

    /// Memory operands have 16 bytes at a multiple of 16.
    pub fn bits(&mut self, op: Bits, d: Reg, s: &Rm) {
        self.rx(OF | op as u32, d, s);
    }

    /// Compares and sets the flags like a comparison of integers without sign; `P`: one is NaN.
    pub fn ucomis(&mut self, w: F, a: Reg, b: &Rm) {
        self.rx(OF | if w == F::F64 { P66 } else { 0 } | 0x2e, a, b);
    }

    /// 0: to nearest, 1: down, 2: up, 3: to zero.
    pub fn round(&mut self, w: F, d: Reg, s: &Rm, mode: i32) {
        let op = OF3A | P66 | if w == F::F64 { 0x0b } else { 0x0a };
        match s {
            Rm::R(s) => self.rr(op, d, *s),
            Rm::M(m) => self.rm(op, d, m, 1),
        }
        // Bit 3: inexact results are no exception.
        self.imm(mode | 8, 1);
    }

    /// From a 64-bit integer. Keeps the upper part of `d`.
    pub fn int_to_float(&mut self, w: F, d: Reg, s: &Rm) {
        self.rx(scalar(w) | REXW | 0x2a, d, s);
    }

    /// To a 64-bit integer, truncated; the smallest one when it does not fit.
    pub fn float_to_int(&mut self, w: F, d: Reg, s: &Rm) {
        self.rx(scalar(w) | REXW | 0x2c, d, s);
    }

    /// From the width `from` to the other one. Keeps the upper part of `d`.
    pub fn float_to_float(&mut self, from: F, d: Reg, s: &Rm) {
        self.rx(scalar(from) | 0x5a, d, s);
    }

    pub fn float_bits(&mut self, d: Reg, s: Reg) {
        self.rr(OF | P66 | REXW | 0x7e, s, d);
    }

    // ------------------------------------------------------------ constants

    /// Equal constants share a place. Only the last ones are looked at, to stay fast with many.
    fn constant(&mut self, pool: u32, bytes: &[u8]) -> M {
        let size = bytes.len();
        let p = &mut self.pool[pool as usize];
        let first = (p.len() / size).saturating_sub(64) * size;
        let at = match p[first..].chunks_exact(size).position(|c| c == bytes) {
            Some(i) => first + i * size,
            None => {
                p.extend_from_slice(bytes);
                p.len() - size
            }
        };
        M::pool(pool << POOL_SHIFT | at as u32)
    }

    /// The bits of a float as a memory operand.
    pub fn float(&mut self, w: F, bits: u64) -> M {
        match w {
            F::F32 => self.constant(POOL4, &(bits as u32).to_le_bytes()),
            F::F64 => self.constant(POOL8, &bits.to_le_bytes()),
        }
    }

    /// The lowest float of a register, the rest is zero.
    pub fn mask(&mut self, bits: u64) -> M {
        self.constant(POOL16, &(bits as u128).to_le_bytes())
    }

    /// A text with a zero at the end.
    pub fn text(&mut self, s: &str) -> M {
        let p = &mut self.pool[POOL1 as usize];
        let at = p.len();
        p.extend_from_slice(s.as_bytes());
        p.push(0);
        M::pool(POOL1 << POOL_SHIFT | at as u32)
    }

    // ---------------------------------------------------------------- finish

    /// Chooses the lengths of the jumps and fills `before`.
    fn relax(&mut self) {
        let n = self.gaps.len();
        self.before.clear();
        self.before.resize(n + 1, 0);
        // Jumps are short until they turn out to be too far; then they stay long, so this ends.
        loop {
            let mut sum = 0;
            for (i, g) in self.gaps.iter().enumerate() {
                self.before[i] = sum;
                sum += match g.kind {
                    ALIGN => {
                        let fill = (g.at + sum).wrapping_neg() & 15;
                        if fill <= g.to { fill } else { 0 }
                    }
                    _ if !g.long => 2,
                    ALWAYS => 5,
                    _ => 6,
                };
            }
            self.before[n] = sum;
            if self.pos as u32 + sum < 128 {
                return;
            }
            let mut changed = false;
            for (i, g) in self.gaps.iter_mut().enumerate() {
                if g.long || g.kind == ALIGN {
                    continue;
                }
                let to = self.labels[g.to as usize];
                let to = to.at + self.before[to.gaps as usize];
                let from = g.at + self.before[i] + 2;
                if i8::try_from(to as i64 - from as i64).is_err() {
                    g.long = true;
                    changed = true;
                }
            }
            if !changed {
                return;
            }
        }
    }

    /// Offset in the finished code.
    pub fn place(&self, p: Pos) -> u32 {
        p.at + self.before[p.gaps as usize]
    }

    /// The code, ready to be placed.
    pub fn finish(&mut self) -> Code {
        self.relax();
        let size = self.pos + self.before[self.gaps.len()] as usize;
        // Where the constants start.
        let align = match self.pool.iter().position(|p| !p.is_empty()) {
            Some(0) => 16,
            Some(1) => 8,
            Some(2) => 4,
            _ => 1,
        };
        let start = size.next_multiple_of(align);
        let total = start + self.pool.iter().map(Vec::len).sum::<usize>();
        let mut out = Vec::with_capacity(total);
        let mut from = 0;
        for (i, g) in self.gaps.iter().enumerate() {
            out.extend_from_slice(&self.buf[from..g.at as usize]);
            from = g.at as usize;
            let length = self.before[i + 1] - self.before[i];
            if g.kind == ALIGN {
                nops(&mut out, length as usize);
                continue;
            }
            let to = self.labels[g.to as usize];
            debug_assert!(to != UNBOUND, "jump to a label without a place");
            let rel = (to.at + self.before[to.gaps as usize]) as i32 - (out.len() as u32 + length) as i32;
            match (g.kind, g.long) {
                (ALWAYS, false) => out.extend([0xeb, rel as u8]),
                (ALWAYS, true) => out.push(0xe9),
                (c, false) => out.extend([0x70 | c, rel as u8]),
                (c, true) => out.extend([0x0f, 0x80 | c]),
            }
            if g.long {
                out.extend(rel.to_le_bytes());
            }
        }
        out.extend_from_slice(&self.buf[from..self.pos]);
        out.resize(start, 0xcc);
        let mut starts = [0; 4];
        for (s, p) in starts.iter_mut().zip(&self.pool) {
            *s = out.len() as u32;
            out.extend_from_slice(p);
        }
        for r in &self.pool_refs {
            let at = self.place(r.pos);
            let to = starts[(r.to >> POOL_SHIFT) as usize] + (r.to & ((1 << POOL_SHIFT) - 1));
            let rel = to as i32 - (at as i32 + 4 + r.tail as i32);
            out[at as usize..at as usize + 4].copy_from_slice(&rel.to_le_bytes());
        }
        let relocs = self
            .relocs
            .iter()
            .map(|r| Reloc { at: self.place(r.pos), sym: r.sym, add: r.add, kind: r.kind })
            .collect();
        Code { bytes: out, relocs }
    }
}

/// Instructions that do nothing, as few as possible.
fn nops(out: &mut Vec<u8>, mut n: usize) {
    const NOPS: [&[u8]; 10] = [
        &[],
        &[0x90],
        &[0x66, 0x90],
        &[0x0f, 0x1f, 0x00],
        &[0x0f, 0x1f, 0x40, 0x00],
        &[0x0f, 0x1f, 0x44, 0x00, 0x00],
        &[0x66, 0x0f, 0x1f, 0x44, 0x00, 0x00],
        &[0x0f, 0x1f, 0x80, 0x00, 0x00, 0x00, 0x00],
        &[0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
        &[0x66, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
    ];
    while n > 0 {
        let k = n.min(9);
        out.extend_from_slice(NOPS[k]);
        n -= k;
    }
}
