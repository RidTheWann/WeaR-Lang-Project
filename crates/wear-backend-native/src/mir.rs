//! MIR: code with virtual registers, between the typed IR and machine code.
//!
//! A function is a list of blocks; the first one is the entry. Everything a program does often and that a
//! processor does in a few instructions (counting references, allocating, checking an index) is *one*
//! instruction here. Its rare path is written out of line by the encoder. So functions stay small, and every
//! pass over them stays fast.
//!
//! # Values
//!
//! A [`V`] holds 64 bits of an integer, or a float. It may be assigned several times (variables of the program
//! are); temporaries are assigned once. Integers are always *extended to 64 bits*: kinds with a sign are sign
//! extended, kinds without are zero extended, `bool` is 0 or 1, the tag of a plain enum is an `i32`. Pointers use
//! all 64 bits. Structs, tuples and optionals of values do not exist here: every part is a value of its own.
//!
//! # Calls
//!
//! Arguments are numbered separately per class. The first six integers and the first eight floats travel in the
//! registers of the C convention of the system (System V: `rdi rsi rdx rcx r8 r9`, `xmm0..7`), the others on
//! the stack in order, like in C. Results: [`MAX_INT_RETS`] integers (`rax rdx rcx rsi rdi r8`) and
//! [`MAX_FLOAT_RETS`] floats (`xmm0..7`). For functions of the runtime there are at most two of each, which is
//! what C does for plain values. Callee-saved registers are those of C, so C can call our functions and the
//! other way round. `bool` and narrow integers in results of C functions are only defined in their low bits:
//! whoever makes the call extends them with [`Inst::Ext`]. Our own functions return extended values, and narrow
//! arguments are always passed extended.
//!
//! # Cold code
//!
//! Blocks marked `cold` are placed behind the rest of the function. A call marked `cold` keeps all
//! registers: the encoder saves the ones that hold live values around it. The register allocator can
//! therefore ignore it. The same is true of the rare path of every instruction that has one.

use std::fmt::{self, Write};

pub const MAX_INT_RETS: usize = 6;
pub const MAX_FLOAT_RETS: usize = 8;

/// A virtual register.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct V(pub u32);

/// A block of the current function.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct B(pub u32);

/// Memory in the frame of the current function.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Slot(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Class {
    Int,
    Float,
}

/// Width of an integer operation. The result of a 32-bit operation is zero extended.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum W {
    W32,
    W64,
}

/// Width of a float operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum F {
    F32,
    F64,
}

/// How a value lies in memory. Integers are extended to 64 bits when they are loaded.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    I8,
    I16,
    I32,
    /// Also pointers and `u64`.
    I64,
    /// Also `bool`.
    U8,
    U16,
    U32,
    F32,
    F64,
}

impl Kind {
    pub fn size(self) -> u32 {
        match self {
            Kind::I8 | Kind::U8 => 1,
            Kind::I16 | Kind::U16 => 2,
            Kind::I32 | Kind::U32 | Kind::F32 => 4,
            Kind::I64 | Kind::F64 => 8,
        }
    }
    pub fn class(self) -> Class {
        if matches!(self, Kind::F32 | Kind::F64) { Class::Float } else { Class::Int }
    }
}

/// Something with a fixed address below 2 GiB.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Sym {
    /// A function of the program, by its number in [`Module::funs`](crate::Module).
    Fun(u32),
    /// A function or variable of the runtime, by its number in `rt::NAMES`.
    Rt(u16),
    /// Byte offset in the data of the program.
    Data(u32),
    /// A fixed address, for functions of the native support code that only the library names.
    Abs(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Base {
    /// Only the displacement and the index.
    None,
    V(V),
    Slot(Slot),
    Sym(Sym),
}

/// `base + index * scale + disp`
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Addr {
    pub base: Base,
    /// The scale is 1, 2, 4 or 8.
    pub index: Option<(V, u8)>,
    pub disp: i32,
}

impl Addr {
    pub fn v(base: V, disp: i32) -> Addr {
        Addr { base: Base::V(base), index: None, disp }
    }
    pub fn slot(s: Slot, disp: i32) -> Addr {
        Addr { base: Base::Slot(s), index: None, disp }
    }
    pub fn sym(s: Sym, disp: i32) -> Addr {
        Addr { base: Base::Sym(s), index: None, disp }
    }
    pub fn plus(self, disp: i32) -> Addr {
        Addr { disp: self.disp + disp, ..self }
    }
}

/// What a memory access refers to. Accesses with different classes never overlap, except that `Any` can
/// overlap with everything. Accesses to `Const` read memory that never changes while it is reachable.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Mem {
    Any,
    /// Length, capacity and data pointer of lists, dicts and sets.
    Head,
    /// Elements of lists, keys and values of dicts and sets.
    Elem,
    /// Fields of class instances.
    Field,
    /// Variables shared by closures.
    Boxed,
    Global,
    Slot,
    /// Payloads of enums, captured values, texts, constants.
    Const,
}

/// Right operand of integer operations.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Opnd {
    V(V),
    /// Sign extended to the width of the operation.
    I(i32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum IntOp {
    Add,
    Sub,
    Mul,
    And,
    Or,
    Xor,
    /// Shifts: the count is at least 0 and less than the width.
    Shl,
    /// Zeros come in.
    Shr,
    /// The sign comes in.
    Sar,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum FloatOp {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum FloatFn {
    /// Changes the sign bit, also of NaN and zero.
    Neg,
    /// Clears the sign bit.
    Abs,
    Sqrt,
    Floor,
    Ceil,
    Trunc,
    /// To the nearest integer, ties to even.
    Round,
}

/// Comparison of integers: with sign (`Lt` ...) or without (`B`elow, `A`bove).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Cc {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    B,
    Be,
    A,
    Ae,
}

impl Cc {
    pub fn negate(self) -> Cc {
        match self {
            Cc::Eq => Cc::Ne,
            Cc::Ne => Cc::Eq,
            Cc::Lt => Cc::Ge,
            Cc::Le => Cc::Gt,
            Cc::Gt => Cc::Le,
            Cc::Ge => Cc::Lt,
            Cc::B => Cc::Ae,
            Cc::Be => Cc::A,
            Cc::A => Cc::Be,
            Cc::Ae => Cc::B,
        }
    }
    /// The comparison with its operands exchanged.
    pub fn swap(self) -> Cc {
        match self {
            Cc::Eq | Cc::Ne => self,
            Cc::Lt => Cc::Gt,
            Cc::Le => Cc::Ge,
            Cc::Gt => Cc::Lt,
            Cc::Ge => Cc::Le,
            Cc::B => Cc::A,
            Cc::Be => Cc::Ae,
            Cc::A => Cc::B,
            Cc::Ae => Cc::Be,
        }
    }
}

/// Comparison of floats as in C: all are false when an operand is NaN, except `Ne`. The `N..` ones are the
/// opposites of the others: true for NaN.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Fcc {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Nlt,
    Nle,
    Ngt,
    Nge,
}

impl Fcc {
    pub fn negate(self) -> Fcc {
        match self {
            Fcc::Eq => Fcc::Ne,
            Fcc::Ne => Fcc::Eq,
            Fcc::Lt => Fcc::Nlt,
            Fcc::Le => Fcc::Nle,
            Fcc::Gt => Fcc::Ngt,
            Fcc::Ge => Fcc::Nge,
            Fcc::Nlt => Fcc::Lt,
            Fcc::Nle => Fcc::Le,
            Fcc::Ngt => Fcc::Gt,
            Fcc::Nge => Fcc::Ge,
        }
    }
}

/// A condition.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cmp {
    Int { cc: Cc, w: W, a: V, b: Opnd },
    /// The left operand is in memory: kind `U8`, `I32`, `U32` or `I64`; `b` is a register of that width or a
    /// constant.
    Mem { cc: Cc, k: Kind, a: Addr, b: Opnd, mem: Mem },
    /// `(a & b) != 0`, or `== 0` when `zero`.
    Test { zero: bool, w: W, a: V, b: Opnd },
    Float { cc: Fcc, w: F, a: V, b: V },
}

impl Cmp {
    pub fn negate(self) -> Cmp {
        match self {
            Cmp::Int { cc, w, a, b } => Cmp::Int { cc: cc.negate(), w, a, b },
            Cmp::Mem { cc, k, a, b, mem } => Cmp::Mem { cc: cc.negate(), k, a, b, mem },
            Cmp::Test { zero, w, a, b } => Cmp::Test { zero: !zero, w, a, b },
            Cmp::Float { cc, w, a, b } => Cmp::Float { cc: cc.negate(), w, a, b },
        }
    }
}

/// Integer kinds of the language, for the instructions that depend on them.
pub use wear_ir::IntKind;

/// What ends the life of an object whose last reference went away.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Drop {
    /// This function, with the object as argument.
    Fun(Sym),
    /// A table of functions, indexed by the class number, the `u32` at offset 4 of the object.
    Class(Sym),
    /// The function whose address is at offset 16 of the object (a function value).
    Closure,
}

/// A panic without operands.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Panic {
    /// Address of the message, a C string.
    pub msg: Sym,
    /// `wr_loc`: file << 20 | line
    pub loc: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DivOp {
    /// Quotient rounded down.
    Floor,
    /// Remainder with the sign of the divisor.
    Mod,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Inst {
    Int { d: V, v: i64 },
    Float { d: V, v: f64, w: F },
    /// `d = s`, both of the same class.
    Mov { d: V, s: V },
    /// The address itself.
    Lea { d: V, a: Addr },
    Load { d: V, k: Kind, a: Addr, mem: Mem },
    /// Stores the low bits.
    Store { k: Kind, a: Addr, s: Opnd, mem: Mem },
    Bin { op: IntOp, w: W, d: V, a: V, b: Opnd },
    /// High half of the 128-bit product.
    MulHigh { signed: bool, d: V, a: V, b: V },
    Neg { w: W, d: V, a: V },
    Not { w: W, d: V, a: V },
    /// Takes the low bits of `a` as a value of an integer kind and extends it.
    Ext { k: Kind, d: V, a: V },
    /// `d = c ? 1 : 0`
    Set { d: V, c: Cmp },
    /// `d = c ? a : b`; both are evaluated. Integers and floats.
    Select { d: V, c: Cmp, a: V, b: V },
    FloatBin { op: FloatOp, w: F, d: V, a: V, b: V },
    FloatFn { op: FloatFn, w: F, d: V, a: V },
    /// From a 64-bit integer, rounded to nearest. `signed` is false for `u64` only.
    IntToFloat { signed: bool, w: F, d: V, a: V },
    /// Between the two widths; `to` is that of the result.
    FloatToFloat { to: F, d: V, a: V },
    /// Truncates, saturates at the limits of the kind, NaN gives 0.
    FloatToInt { k: IntKind, w: F, d: V, a: V },
    /// The bits of an `f64` as an integer.
    Bits { d: V, a: V },

    /// Division of two integers of kind `k`. Panics with "integer division by zero" when `b` is 0.
    /// `min // -1` wraps to `min`.
    Div { op: DivOp, k: IntKind, d: V, a: V, b: V, loc: u32 },
    /// `<<` and `>>` of the language, `n` of the same kind as `a`. Panics with "negative shift count"
    /// when `n` is negative. A count of at least the width gives 0, or -1 for `>>` of a negative value. The
    /// result is extended.
    Shift { left: bool, k: IntKind, d: V, a: V, n: V, loc: u32 },
    /// Position of an element: `d = i` if `0 <= i < len`, else `i + len` if that is in range, else
    /// `wr_panic_index(i, len, loc)`. `len` is an `i64` in memory.
    Index { d: V, i: V, len: Addr, loc: u32 },
    /// Panics when `c` is true.
    Check { c: Cmp, panic: Panic },

    /// One more reference to the object `p`, whose first `u32` is the count. `null`: may be null, then nothing
    /// happens. `fixed`: may be a static object, whose count has the top bit set and stays as it is.
    Retain { p: V, null: bool, fixed: bool },
    /// One reference less. Calls `drop` when it was the last one.
    Release { p: V, null: bool, fixed: bool, drop: Drop },
    /// Memory of a constant size up to 1024 from the free list of its size class, like `wr_alloc`.
    Alloc { d: V, size: u32 },
    /// Gives it back. `p` is not null.
    Free { p: V, size: u32 },

    /// Goes to a cold block when `c` is true.
    Exit { c: Cmp, to: B },
    Call(Box<Call>),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Call {
    pub to: Callee,
    pub args: Vec<Arg>,
    pub rets: Vec<V>,
    /// Happens rarely: keeps all registers, see the module documentation.
    pub cold: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Callee {
    Sym(Sym),
    V(V),
    /// Through a pointer in memory.
    Mem(Addr),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Arg {
    V(V),
    Int(i64),
    /// An address.
    Lea(Addr),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Term {
    Jump(B),
    If { c: Cmp, yes: B, no: B },
    Ret(Vec<V>),
    /// Calls the last function and returns whatever it returns. All arguments fit in registers, and none of them
    /// points into this frame.
    TailCall(Box<Call>),
    /// The instruction before does not return.
    Never,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Block {
    pub insts: Vec<Inst>,
    pub term: Term,
    pub cold: bool,
    /// Number of loops around it.
    pub depth: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SlotInfo {
    pub size: u32,
    /// 8 or 16
    pub align: u32,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Fun {
    pub name: String,
    pub params: Vec<V>,
    /// Class of every virtual register.
    pub regs: Vec<Class>,
    /// Registers that hold a pointer to an object and never null, unless the object was moved away. Only a hint
    /// for the optimiser.
    pub objects: Vec<V>,
    pub slots: Vec<SlotInfo>,
    pub blocks: Vec<Block>,
}

impl Inst {
    /// Calls `f` for every register the instruction reads.
    pub fn uses(&self, f: &mut impl FnMut(V)) {
        use Inst::*;
        match self {
            Int { .. } | Float { .. } | Alloc { .. } => {}
            Mov { s, .. } => f(*s),
            Lea { a, .. } | Load { a, .. } => a.uses(f),
            Store { a, s, .. } => {
                a.uses(f);
                s.uses(f);
            }
            Bin { a, b, .. } => {
                f(*a);
                b.uses(f);
            }
            MulHigh { a, b, .. } | FloatBin { a, b, .. } | Div { a, b, .. } => {
                f(*a);
                f(*b);
            }
            Neg { a, .. }
            | Not { a, .. }
            | Ext { a, .. }
            | FloatFn { a, .. }
            | IntToFloat { a, .. }
            | FloatToFloat { a, .. }
            | FloatToInt { a, .. }
            | Bits { a, .. } => f(*a),
            Set { c, .. } | Check { c, .. } | Exit { c, .. } => c.uses(f),
            Select { c, a, b, .. } => {
                c.uses(f);
                f(*a);
                f(*b);
            }
            Shift { a, n, .. } => {
                f(*a);
                f(*n);
            }
            Index { i, len, .. } => {
                f(*i);
                len.uses(f);
            }
            Retain { p, .. } | Release { p, .. } | Free { p, .. } => f(*p),
            Call(c) => c.uses(f),
        }
    }

    /// Calls `f` for every register the instruction writes.
    pub fn defs(&self, f: &mut impl FnMut(V)) {
        use Inst::*;
        match self {
            Int { d, .. }
            | Float { d, .. }
            | Mov { d, .. }
            | Lea { d, .. }
            | Load { d, .. }
            | Bin { d, .. }
            | MulHigh { d, .. }
            | Neg { d, .. }
            | Not { d, .. }
            | Ext { d, .. }
            | Set { d, .. }
            | Select { d, .. }
            | FloatBin { d, .. }
            | FloatFn { d, .. }
            | IntToFloat { d, .. }
            | FloatToFloat { d, .. }
            | FloatToInt { d, .. }
            | Bits { d, .. }
            | Div { d, .. }
            | Shift { d, .. }
            | Index { d, .. }
            | Alloc { d, .. } => f(*d),
            Store { .. } | Check { .. } | Retain { .. } | Release { .. } | Free { .. } | Exit { .. } => {}
            Call(c) => c.rets.iter().for_each(|v| f(*v)),
        }
    }
}

impl Inst {
    /// Calls `f` for every register, first for those the instruction reads, then with `true` for those it writes.
    pub fn each_mut(&mut self, f: &mut impl FnMut(&mut V, bool)) {
        use Inst::*;
        match self {
            Int { d, .. } | Float { d, .. } | Alloc { d, .. } => f(d, true),
            Mov { d, s } => {
                f(s, false);
                f(d, true);
            }
            Lea { d, a } | Load { d, a, .. } => {
                a.each_mut(&mut |v| f(v, false));
                f(d, true);
            }
            Store { a, s, .. } => {
                a.each_mut(&mut |v| f(v, false));
                s.each_mut(&mut |v| f(v, false));
            }
            Bin { d, a, b, .. } => {
                f(a, false);
                b.each_mut(&mut |v| f(v, false));
                f(d, true);
            }
            MulHigh { d, a, b, .. } | FloatBin { d, a, b, .. } | Div { d, a, b, .. } | Shift { d, a, n: b, .. } => {
                f(a, false);
                f(b, false);
                f(d, true);
            }
            Neg { d, a, .. }
            | Not { d, a, .. }
            | Ext { d, a, .. }
            | FloatFn { d, a, .. }
            | IntToFloat { d, a, .. }
            | FloatToFloat { d, a, .. }
            | FloatToInt { d, a, .. }
            | Bits { d, a } => {
                f(a, false);
                f(d, true);
            }
            Set { d, c } => {
                c.each_mut(&mut |v| f(v, false));
                f(d, true);
            }
            Check { c, .. } | Exit { c, .. } => c.each_mut(&mut |v| f(v, false)),
            Select { d, c, a, b } => {
                c.each_mut(&mut |v| f(v, false));
                f(a, false);
                f(b, false);
                f(d, true);
            }
            Index { d, i, len, .. } => {
                f(i, false);
                len.each_mut(&mut |v| f(v, false));
                f(d, true);
            }
            Retain { p, .. } | Release { p, .. } | Free { p, .. } => f(p, false),
            Call(c) => {
                c.each_mut(&mut |v| f(v, false));
                c.rets.iter_mut().for_each(|v| f(v, true));
            }
        }
    }
}

impl Addr {
    pub fn each_mut(&mut self, f: &mut impl FnMut(&mut V)) {
        if let Base::V(v) = &mut self.base {
            f(v);
        }
        if let Some((v, _)) = &mut self.index {
            f(v);
        }
    }

    pub fn uses(&self, f: &mut impl FnMut(V)) {
        if let Base::V(v) = self.base {
            f(v);
        }
        if let Some((v, _)) = self.index {
            f(v);
        }
    }
}

impl Opnd {
    pub fn each_mut(&mut self, f: &mut impl FnMut(&mut V)) {
        if let Opnd::V(v) = self {
            f(v);
        }
    }

    pub fn uses(&self, f: &mut impl FnMut(V)) {
        if let Opnd::V(v) = self {
            f(*v);
        }
    }
}

impl Cmp {
    pub fn each_mut(&mut self, f: &mut impl FnMut(&mut V)) {
        match self {
            Cmp::Int { a, b, .. } | Cmp::Test { a, b, .. } => {
                f(a);
                b.each_mut(f);
            }
            Cmp::Mem { a, b, .. } => {
                a.each_mut(f);
                b.each_mut(f);
            }
            Cmp::Float { a, b, .. } => {
                f(a);
                f(b);
            }
        }
    }

    pub fn uses(&self, f: &mut impl FnMut(V)) {
        match self {
            Cmp::Int { a, b, .. } | Cmp::Test { a, b, .. } => {
                f(*a);
                b.uses(f);
            }
            Cmp::Mem { a, b, .. } => {
                a.uses(f);
                b.uses(f);
            }
            Cmp::Float { a, b, .. } => {
                f(*a);
                f(*b);
            }
        }
    }
}

impl Call {
    /// Without the results.
    pub fn each_mut(&mut self, f: &mut impl FnMut(&mut V)) {
        match &mut self.to {
            Callee::Sym(_) => {}
            Callee::V(v) => f(v),
            Callee::Mem(a) => a.each_mut(f),
        }
        for a in &mut self.args {
            match a {
                Arg::V(v) => f(v),
                Arg::Int(_) => {}
                Arg::Lea(a) => a.each_mut(f),
            }
        }
    }

    pub fn uses(&self, f: &mut impl FnMut(V)) {
        match &self.to {
            Callee::Sym(_) => {}
            Callee::V(v) => f(*v),
            Callee::Mem(a) => a.uses(f),
        }
        for a in &self.args {
            match a {
                Arg::V(v) => f(*v),
                Arg::Int(_) => {}
                Arg::Lea(a) => a.uses(f),
            }
        }
    }
}

impl Block {
    /// The block, leaving an empty one behind.
    pub fn take(&mut self) -> Block {
        let Block { cold, depth, .. } = *self;
        std::mem::replace(self, Block { insts: vec![], term: Term::Never, cold, depth })
    }

    /// Calls `f` for every target of a jump.
    pub fn retarget(&mut self, f: &mut impl FnMut(&mut B)) {
        for i in &mut self.insts {
            if let Inst::Exit { to, .. } = i {
                f(to);
            }
        }
        match &mut self.term {
            Term::Jump(t) => f(t),
            Term::If { yes, no, .. } => {
                f(yes);
                f(no);
            }
            Term::Ret(_) | Term::TailCall(_) | Term::Never => {}
        }
    }
}

impl Term {
    pub fn each_mut(&mut self, f: &mut impl FnMut(&mut V)) {
        match self {
            Term::Jump(_) | Term::Never => {}
            Term::If { c, .. } => c.each_mut(f),
            Term::Ret(vs) => vs.iter_mut().for_each(f),
            Term::TailCall(c) => c.each_mut(f),
        }
    }

    pub fn uses(&self, f: &mut impl FnMut(V)) {
        match self {
            Term::Jump(_) | Term::Never => {}
            Term::If { c, .. } => c.uses(f),
            Term::Ret(vs) => vs.iter().for_each(|v| f(*v)),
            Term::TailCall(c) => c.uses(f),
        }
    }

    pub fn targets(&self, f: &mut impl FnMut(B)) {
        match self {
            Term::Jump(b) => f(*b),
            Term::If { yes, no, .. } => {
                f(*yes);
                f(*no);
            }
            Term::Ret(_) | Term::TailCall(_) | Term::Never => {}
        }
    }
}

// ---------------------------------------------------------------- text form

impl fmt::Debug for V {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "v{}", self.0)
    }
}

impl fmt::Debug for B {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "b{}", self.0)
    }
}

impl fmt::Debug for Slot {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "s{}", self.0)
    }
}

impl fmt::Debug for Base {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Base::None => write!(f, "0"),
            Base::V(v) => write!(f, "{v:?}"),
            Base::Slot(s) => write!(f, "{s:?}"),
            Base::Sym(s) => write!(f, "{}", sym_name(*s)),
        }
    }
}

impl fmt::Debug for Addr {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "[{:?}", self.base)?;
        if let Some((v, s)) = self.index {
            write!(f, " + {v:?}*{s}")?;
        }
        if self.disp != 0 {
            write!(f, " {} {}", if self.disp < 0 { '-' } else { '+' }, self.disp.unsigned_abs())?;
        }
        write!(f, "]")
    }
}

impl fmt::Debug for Opnd {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Opnd::V(v) => write!(f, "{v:?}"),
            Opnd::I(i) => write!(f, "{i}"),
        }
    }
}

impl fmt::Debug for Cmp {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Cmp::Int { cc, w, a, b } => write!(f, "{a:?} {cc:?}.{w:?} {b:?}"),
            Cmp::Mem { cc, k, a, b, .. } => write!(f, "{k:?}{a:?} {cc:?} {b:?}"),
            Cmp::Test { zero, w, a, b } => write!(f, "{a:?} &.{w:?} {b:?} {} 0", if *zero { "==" } else { "!=" }),
            Cmp::Float { cc, w, a, b } => write!(f, "{a:?} {cc:?}.{w:?} {b:?}"),
        }
    }
}

fn sym_name(s: Sym) -> String {
    match s {
        Sym::Fun(n) => format!("f{n}"),
        Sym::Rt(n) => crate::rt::NAMES.get(n as usize).map_or_else(|| format!("rt{n}"), |n| n.to_string()),
        Sym::Data(n) => format!("data+{n}"),
        Sym::Abs(n) => format!("{n:#x}"),
    }
}

/// Readable text, for `wear emit --mir` and for failing tests.
pub fn dump(f: &Fun) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "fun {}({:?})", f.name, f.params);
    for (i, s) in f.slots.iter().enumerate() {
        let _ = writeln!(out, "  s{i}: {} bytes", s.size);
    }
    for (i, b) in f.blocks.iter().enumerate() {
        let _ = writeln!(out, "b{i}:{}{}", if b.cold { " cold" } else { "" }, if b.depth > 0 { format!(" depth {}", b.depth) } else { String::new() });
        for inst in &b.insts {
            let _ = match inst {
                Inst::Call(c) => {
                    let to = match &c.to {
                        Callee::Sym(s) => sym_name(*s),
                        Callee::V(v) => format!("{v:?}"),
                        Callee::Mem(a) => format!("{a:?}"),
                    };
                    writeln!(out, "    {:?} = call{} {to}({:?})", c.rets, if c.cold { " cold" } else { "" }, c.args)
                }
                i => writeln!(out, "    {i:?}"),
            };
        }
        let _ = writeln!(out, "    {:?}", b.term);
    }
    out
}
