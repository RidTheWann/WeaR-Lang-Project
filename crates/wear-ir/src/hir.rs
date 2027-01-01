//! The typed IR.
//!
//! # Conventions every producer and consumer relies on
//!
//! * **Evaluation order** is strictly left to right: operands, arguments, literal elements,
//!   then the operation. For `Assign(place, value)` the sub-expressions of `place` are
//!   evaluated first, then `value`, then the bounds check and the store. WeaR code runs the right
//!   side first; where that makes a difference sema puts the value in a local before.
//!   `OpAssign` and `StrAppend` read the old value before `value` is evaluated.
//! * **Place expressions** are `Local`, `Global`, `Field`, `Index`, `DictIndex`, `TupleField`.
//!   The base of a `Field` on a class is any expression (it yields a reference). The base of a
//!   `Field` on a *struct* that is assigned through must itself be a place, so
//!   `ps[i].pos.x = 1.0` is `Field(Field(Index(ps, i), pos), x)` and updates the list element in
//!   place, without copying the element.
//! * **Values.** Bool, numbers, Ptr, tuples, structs and optionals of those are copied. Str,
//!   List, Dict, Set, Class, Func, JsVal and data enums are references: copying one copies the
//!   reference (native: reference count + 1). A place of struct/tuple type used as a value is a copy;
//!   later changes to the place must not be visible through the copy.
//! * **Memory (native/wasm).** Every local owns its value and releases it at the end of the block
//!   that holds its `Let`, on every exit path. Function parameters are *borrowed*: the caller keeps
//!   them alive for the whole call; a parameter that is assigned to (`Local::mutated`) must be
//!   copied into an owned variable on entry. Function results are owned by the caller.
//! * **No null.** Sema guarantees that a local or field is never read before it was assigned,
//!   except for globals with `needs_check`.
//! * **Ints** wrap to their width in release builds and panic on overflow in debug builds, like Rust.
//!   Division and modulo floor like Python (`-7 div 2 == -4`, `-7 % 2 == 1`); a zero divisor panics.
//!   Float `%` also takes the sign of the divisor. Shift counts `>=` width give 0 (or -1 for the
//!   right shift of a negative number); a negative count panics.
//! * **Panics** are bugs in the user program. They print `panic: <message>` and then
//!   `  at <path>:<line>` to stderr and end the process with exit code 101. They cannot be caught.
//! * **Errors** (`Raise`) are ordinary values of a class derived from `Error` and unwind to the
//!   nearest matching `Try`. Sema wraps the body of `Program::main` so nothing ever escapes it.

use crate::types::*;
use std::collections::BTreeMap;
use std::rc::Rc;
use wear_syntax::source::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FuncId(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GlobalId(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExternId(pub u32);
/// Index into [`Program::slots`] and into every [`Class::vtable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SlotId(pub u32);
/// Index into [`Func::locals`] of the function that contains the expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalId(pub u32);

/// A whole program after monomorphization. Everything in it is reachable.
#[derive(Clone, Debug)]
pub struct Program {
    pub types: TypeTable,
    pub classes: Vec<Class>,
    pub structs: Vec<Struct>,
    pub enums: Vec<Enum>,
    pub globals: Vec<Global>,
    pub funcs: Vec<Func>,
    pub externs: Vec<Extern>,
    pub slots: Vec<Slot>,
    /// Runs the top-level statements of all modules in dependency order. No parameters, returns Unit.
    pub main: FuncId,
    /// `fn(Error)`: reports an error that left a function which the host called, and ends the program.
    /// `None` when no such function raises. `main` handles its own errors.
    pub uncaught: Option<FuncId>,
    /// Hash and equality functions for every type used as a dict key or set element that is not
    /// Int, Float, Bool or Str (those are built into the backends).
    pub key_ops: BTreeMap<TypeId, KeyOps>,
    /// The built-in class `Error`. Field 0 is `message: str`.
    pub error_class: ClassId,
    /// False when no function that is ever used as a value can raise.
    pub any_closure_raises: bool,
    /// Standard modules that were imported (`game`, `web`, ...), in import order. Drivers link the
    /// matching native or JavaScript support code.
    pub std_modules: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct KeyOps {
    /// `fn(T) -> int`
    pub hash: FuncId,
    /// `fn(T, T) -> bool`
    pub eq: FuncId,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    pub ty: TypeId,
}

#[derive(Clone, Debug)]
pub struct Class {
    /// Display name, e.g. `Stack[int]`.
    pub name: String,
    /// Unique identifier, valid in C and JavaScript.
    pub symbol: String,
    pub base: Option<ClassId>,
    /// Inherited fields come first, in the order of the base class.
    pub fields: Vec<Field>,
    /// One entry per program slot; `None` when the class has no such method.
    pub vtable: Vec<Option<FuncId>>,
    /// `__del__` of this class or the nearest base: `fn(self)`. Native/wasm run it when the last
    /// strong reference goes away, before the fields are released. JavaScript never runs it.
    pub del: Option<FuncId>,
}

/// One virtual method (name + concrete parameter types).
#[derive(Clone, Debug)]
pub struct Slot {
    pub name: String,
    /// Class in which the method first appears.
    pub class: ClassId,
    /// Parameter types without `self`.
    pub params: Vec<TypeId>,
    pub ret: TypeId,
    pub raises: bool,
}

#[derive(Clone, Debug)]
pub struct Struct {
    pub name: String,
    pub symbol: String,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug)]
pub struct Enum {
    pub name: String,
    pub symbol: String,
    /// The tag of a variant is its index. An enum in which no variant has fields is *plain* and is
    /// represented by its tag alone; every other enum is an immutable reference type that may be
    /// recursive.
    pub variants: Vec<Variant>,
}

impl Enum {
    pub fn is_plain(&self) -> bool {
        self.variants.iter().all(|v| v.fields.is_empty())
    }
}

#[derive(Clone, Debug)]
pub struct Variant {
    pub name: String,
    pub fields: Vec<Field>,
}

/// A top-level variable that some function uses. (Top-level variables that only the top-level
/// code uses are plain locals of `main`.)
#[derive(Clone, Debug)]
pub struct Global {
    pub name: String,
    pub symbol: String,
    pub ty: TypeId,
    /// Reads must panic with "global 'x' used before it was initialised" if it was never assigned.
    /// Only set for types without a natural zero value.
    pub needs_check: bool,
    /// A variable of the program itself, no constant and nothing of the library.
    pub varies: bool,
}

#[derive(Clone, Debug)]
pub struct Extern {
    pub name: String,
    pub params: Vec<TypeId>,
    pub ret: TypeId,
    /// C symbol. `str` is passed as a NUL-terminated `const char*`; numbers as the matching C type;
    /// class instances and lists cannot cross. Symbols starting with `wr_` are runtime functions and
    /// receive the runtime's own representation (`wr_str*`).
    pub c: Option<String>,
    /// JavaScript expression that evaluates to the function to call.
    pub js: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Func {
    /// Display name, e.g. `Stack[int].push`.
    pub name: String,
    /// Unique identifier, valid in C and JavaScript.
    pub symbol: String,
    /// First `params.len()` locals, in order. For methods the first one is `self`.
    pub params: Vec<LocalId>,
    /// Variables taken from the enclosing function. Non-empty only for closures.
    pub captures: Vec<LocalId>,
    pub ret: TypeId,
    pub locals: Vec<Local>,
    pub body: Block,
    /// May end by raising an error.
    pub raises: bool,
    /// Method of a struct that modifies `self`: argument 0 of every call is a place and the callee
    /// updates it. Parameter 0 then stands for the caller's variable.
    pub self_inout: bool,
    /// Is only ever called through a closure value.
    pub is_closure: bool,
    /// Which function of the program it is when it is used as a value, see `Builtin::SameFn`.
    pub origin: Option<Origin>,
    /// What Python calls the function (`Dog.speak`, `outer.<locals>.inner`), see `Builtin::FnName`.
    pub called: Option<String>,
    /// The captured variable that has its name, or a function value with the same one: `@wraps(f)`.
    pub called_as: Option<u32>,
    /// Name under which the function is visible to the host (JS module export, wasm export, C symbol).
    pub export: Option<String>,
    /// Exported functions: the default values of the parameters that are literals, for hosts that may leave
    /// arguments out. In calls within the program the front end has filled them in.
    pub defaults: Vec<Option<ExprKind>>,
    pub span: Span,
}

/// `Origin::name` of a closure that only converts what the function in its captured variable takes and gives. For the
/// program it is that function.
pub const WRAPPER: &str = "=";

/// `button.on_click` makes a new closure every time, and all of them are the same method.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Origin {
    pub name: String,
    /// A method of the object in the only captured variable.
    pub bound: bool,
}

#[derive(Clone, Debug)]
pub struct Local {
    pub name: String,
    pub ty: TypeId,
    /// Captured by a closure *and* assigned after its initialisation: lives in a shared,
    /// reference counted cell. Every execution of its `Let` creates a new cell.
    pub boxed: bool,
    /// Assigned (or modified in place, for structs) after its initialisation.
    pub mutated: bool,
    /// Made by the compiler; the program cannot see how long it lives.
    pub hidden: bool,
}

pub type Block = Vec<Stmt>;

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    /// Declares a local; its scope is the rest of the enclosing block. Without a value it will be
    /// assigned before it is read.
    Let(LocalId, Option<Expr>),
    Assign(Expr, Expr),
    /// `place op= value` with primitive numeric operands of the same type. The place is evaluated once.
    OpAssign(Expr, BinOp, Expr),
    /// `place += value` on strings. Must be amortized O(len(value)) when the place holds the only
    /// reference. (JavaScript: plain `+=`.)
    StrAppend(Expr, Expr),
    /// Evaluates and drops the value.
    Expr(Expr),
    If(Expr, Block, Block),
    /// `while cond { body; step }`; `continue` jumps to `step`. `cond` is re-evaluated every time.
    Loop { cond: Expr, body: Block, step: Block },
    /// `for var in start..end by step`. The bounds are Int(I64), evaluated once. `step` is not 0.
    /// `var` is a new variable in every iteration; assigning to it does not change the iteration.
    /// Neither `var` nor the hidden counter ever overflows.
    ForRange { var: LocalId, start: Expr, end: Expr, step: i64, body: Block },
    /// Both refer to the innermost `Loop`/`ForRange`.
    Break,
    Continue,
    /// `None` in functions returning Unit.
    Return(Option<Expr>),
    /// Value is a class instance derived from `Error`.
    Raise(Expr),
    Try {
        body: Block,
        catches: Vec<Catch>,
        /// Runs on every way out of `body` and `catches`, including return/break/continue/raise.
        finally: Option<Block>,
    },
    /// Writes the values one after another without separators. Each has type Str, Int, Float or Bool
    /// and is written exactly like the matching `*ToStr` builtin would format it.
    Print { parts: Vec<Expr>, stderr: bool },
    Block(Block),
}

#[derive(Clone, Debug)]
pub struct Catch {
    /// Catches instances of this class and its subclasses. The first matching entry wins.
    pub class: ClassId,
    pub var: Option<LocalId>,
    pub body: Block,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: TypeId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    /// Type is any Int kind; always in range for it.
    Int(i128),
    Float(f64),
    Bool(bool),
    Str(Rc<str>),
    /// `none` of an Optional type. With a class type only as the value of an `Assign`: the variable
    /// lets go of its object and is not read before the next assignment.
    None,
    /// Wraps a plain value into an Optional.
    Some(Box<Expr>),
    Local(LocalId),
    Global(GlobalId),
    /// A non-closure function used as a value.
    FuncRef(FuncId),
    /// The closure that is currently executing (recursive local functions). Only inside closures.
    CurrentClosure,
    /// Creates a closure. `captures[i]` is a local of the current function and initialises
    /// `func.captures[i]`: a boxed local shares its cell, any other local is copied.
    Closure { func: FuncId, captures: Vec<LocalId> },

    /// Neg on Int/Float, BitNot on Int, Not on Bool.
    Unary(UnOp, Box<Expr>),
    /// Arithmetic: both operands and the result have the same Int or Float type.
    /// Comparisons: both operands have the same Int, Float or Bool type; the result is Bool.
    Binary(BinOp, Box<Expr>, Box<Expr>),
    /// Short-circuit operators on Bool.
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    /// `cond ? then : other`, only one branch is evaluated.
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    /// Runs the statements, then yields the value. The statements contain no break/continue/return
    /// that leaves the block; they may raise. Locals declared inside are visible in the value.
    Block(Block, Box<Expr>),

    /// Numeric conversion between any two of Int/Float/Bool types. Float to int truncates toward
    /// zero, saturates at the limits and maps NaN to 0. Int to narrower int wraps.
    Cast(Box<Expr>),
    /// Subclass to base class (no-op). Also `Optional[Sub]` to `Optional[Base]`.
    /// Also of the object that a function returns.
    Upcast(Box<Expr>),
    /// Base class to subclass; sema already proved it with an `IsInstance` test.
    Downcast(Box<Expr>),
    /// Dynamic type test, true for subclasses.
    IsInstance(Box<Expr>, ClassId),
    /// `optional == none`
    IsNone(Box<Expr>),
    /// Payload of an optional. With `checked`, none panics with "value is none"; without, sema
    /// proved that it is present.
    Unwrap { expr: Box<Expr>, checked: bool },

    Call(FuncId, Vec<Expr>),
    /// `args[0]` is the receiver; its static class is `slots[slot].class` or a subclass.
    CallVirtual(SlotId, Vec<Expr>),
    CallClosure(Box<Expr>, Vec<Expr>),
    CallExtern(ExternId, Vec<Expr>),
    Builtin(Builtin, Vec<Expr>),

    /// New instance with *unassigned* fields. Sema assigns every field before it is read.
    New(ClassId),
    /// All fields in order.
    StructLit(StructId, Vec<Expr>),
    /// Variant index and payload.
    EnumLit(EnumId, u32, Vec<Expr>),
    TupleLit(Vec<Expr>),
    ListLit(Vec<Expr>),
    SetLit(Vec<Expr>),
    DictLit(Vec<(Expr, Expr)>),

    /// Field of a class or struct.
    Field(Box<Expr>, u32),
    TupleField(Box<Expr>, u32),
    /// Tag as Int(I64).
    EnumTag(Box<Expr>),
    /// Payload field; sema proved that the value holds this variant.
    EnumField(Box<Expr>, u32, u32),
    /// List element. Negative indices count from the end; out of range panics with
    /// "index out of range: index I, length N". With `unchecked`, sema proved `0 <= index < len`.
    Index { list: Box<Expr>, index: Box<Expr>, unchecked: bool },
    /// Dict entry. Reading (also in OpAssign/StrAppend or as the base of a Field) panics with
    /// "key not found: K" when missing; as the direct target of `Assign` it inserts or replaces.
    DictIndex(Box<Expr>, Box<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOp {
    Neg,
    BitNot,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    /// Float division (IEEE: x/0 is inf or NaN).
    Div,
    /// Floor division; on Int and Float.
    FloorDiv,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl BinOp {
    pub fn is_comparison(self) -> bool {
        matches!(self, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
    }
}

/// Operations implemented by each backend's runtime.
///
/// Signatures use `s` = str, `i` = int, `f` = float, `b` = bool, `L` = list[T], `D` = dict[K, V],
/// `S` = set[T], `?` = optional. String positions and lengths count Unicode code points.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Builtin {
    // ---- strings
    /// (s) -> i, O(1) or amortized O(1)
    StrLen,
    /// (s, s, ...) -> s; two or more parts, one allocation
    StrConcat,
    /// (s, s) -> b
    StrEq,
    /// (s, s) -> i: -1, 0 or 1 by code point order
    StrCmp,
    /// (s, i) -> s: one code point; negative index from the end; panics like `Index`
    StrIndex,
    /// (s, i lo, i hi) -> s: Python slice without step; both bounds are normalised and clamped here
    StrSlice,
    /// (s, s needle, i start) -> i or -1
    StrFind,
    /// (s, s needle) -> i or -1, last occurrence
    StrRFind,
    /// (s, s old, s new) -> s, all occurrences; an empty `old` returns the string unchanged
    StrReplace,
    /// (s, s sep) -> list[str]; an empty separator panics with "empty separator"
    StrSplit,
    /// (s) -> list[str], splits on runs of ASCII whitespace, no empty parts
    StrSplitWs,
    /// (s sep, list[str]) -> s
    StrJoin,
    /// (s) -> s, ASCII letters only
    StrUpper,
    StrLower,
    /// (s, s chars, i mode) -> s; mode 1 = left, 2 = right, 3 = both
    StrStrip,
    /// (s, s) -> b
    StrStartsWith,
    StrEndsWith,
    /// (s, i) -> s; n <= 0 gives ""
    StrRepeat,
    /// (s) -> i code point; panics with "ord() expects one character" unless len is 1
    StrOrd,
    /// (i) -> s; panics with "invalid code point: N"
    StrChr,
    /// Iteration by opaque offset, starting at 0: (s) -> i end offset
    StrOffEnd,
    /// (s, i off) -> i offset after the character at `off`
    StrOffNext,
    /// (s, i off) -> s the character at `off`
    StrOffChar,
    /// (s) -> int?; optional sign, digits with single `_` between digits, surrounding whitespace ok
    StrParseInt,
    /// (s) -> float?; decimal or exponent form, `inf`, `nan`, surrounding whitespace ok
    StrParseFloat,
    /// (any Int) -> s
    IntToStr,
    /// (f) -> s; exactly like Python's repr(float): shortest digits that round-trip, `1.0`, `1e+16`,
    /// `1e-05`, `inf`, `-inf`, `nan`. F32 arguments are formatted as their shortest F32 digits.
    FloatToStr,
    /// (f, i digits) -> s; like Python's '%.Nf' (exact value, ties to even), any magnitude
    FloatToFixed,
    /// (b) -> s: `true` / `false`
    BoolToStr,

    // ---- lists
    /// (L) -> i
    ListLen,
    /// (L, T)
    ListPush,
    /// (L) -> T, panics with "pop from empty list"
    ListPop,
    /// (L, i, T); index clamped like Python
    ListInsert,
    /// (L, i) -> T; negative ok, panics like `Index`
    ListRemoveAt,
    /// (L)
    ListClear,
    /// (L, i lo, i hi) -> L; normalised and clamped here
    ListSlice,
    /// (L, L) -> L new list
    ListConcat,
    /// (L, L); second list may be the first one
    ListExtend,
    /// (L, i) -> L
    ListRepeat,
    /// (L) -> L
    ListCopy,
    /// (L) in place
    ListReverse,
    /// (L, i, i); indices already in range
    ListSwap,
    /// (L, i): capacity hint
    ListReserve,

    // ---- dicts and sets: iteration order is insertion order
    /// (D) -> i
    DictLen,
    /// (D, K) -> V?  (V is never optional itself; sema rejects optional values here)
    DictGet,
    /// (D, K) -> b
    DictHas,
    /// (D, K) -> b, true if it was present
    DictRemove,
    /// (D)
    DictClear,
    /// (D) -> D
    DictCopy,
    /// (D, i pos) -> i: position of the first entry at or after `pos`, or -1. Start with 0, go on
    /// with result + 1. Memory safe even if the dict changes in between.
    DictNext,
    /// (D, i pos) -> K / V; `pos` came from DictNext
    DictKeyAt,
    DictValueAt,
    /// Same for sets
    SetLen,
    SetAdd,
    SetHas,
    SetRemove,
    SetClear,
    SetCopy,
    SetNext,
    SetAt,

    // ---- references
    /// (ref, ref) -> b identity
    RefEq,
    /// (function, function) -> b: the same function, or the same method of the same object
    SameFn,
    /// (function) -> s: `Func::called` of the function in the value
    FnName,
    /// (function) -> b: the function in the value makes the objects of a class, whose name `FnName` gives
    FnIsClass,
    /// (function) -> i: number of a function that uses no variables of another one, 0 for the others. Every
    /// process of a running program has the same numbers. That of a function without a name that uses
    /// variables of the program is negative.
    FnId,
    /// (i) -> the function with this number > 0
    FnOf,
    /// (ref) -> b: false when there is no second reference to the object, not even a weak one. Only native
    /// programs count them, the others say true.
    RefShared,
    /// (C) -> weak C
    WeakNew,
    /// (weak C) -> C?; none once the object is gone
    WeakGet,
    /// (C) -> s: name of the dynamic class
    ClassName,

    // ---- hashing for key_ops: results are non-negative and below 2^53
    /// (any Int or Bool) -> i
    HashInt,
    HashFloat,
    HashStr,
    /// (C) -> i: by identity
    HashRef,
    /// (function) -> i: the same number for functions that `SameFn` finds equal
    HashFn,
    /// (ref) -> i: another number for every object that is alive
    RefId,
    /// (i, i) -> i
    HashCombine,

    // ---- math on f, results f
    Sqrt,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    /// (y, x)
    Atan2,
    Sinh,
    Cosh,
    Tanh,
    Exp,
    Log,
    Log2,
    Log10,
    Pow,
    Floor,
    Ceil,
    Trunc,
    /// (f) -> f; ties to even like Python's round()
    RoundEven,
    Abs,

    // ---- system
    /// () -> f seconds since 1970
    TimeNow,
    /// () -> f monotonic seconds
    TimeMono,
    /// (f seconds); no-op in browsers
    Sleep,
    /// (b keep) -> s?: next line of stdin, none at the end of input. `keep`: with its line break, always `\n`,
    /// if it has one. Flushes stdout.
    ReadLine,
    /// (s path) -> s?; none on any failure
    ReadFile,
    /// (s path, s text, i how) -> b success; how: 0 = new contents, 1 = append, 2 = the file must be new
    WriteFile,
    /// (s path) -> list[u8]?
    ReadBytes,
    /// (s path, list[u8] data, i how) -> b, like `WriteFile`
    WriteBytes,
    /// (s) -> b
    FileExists,
    RemoveFile,
    MakeDir,
    /// (s) -> list[str]?: sorted names without `.` and `..`
    ListDir,
    /// () -> i: why the last of these file operations failed, with the numbers of Linux
    FileError,
    /// () -> list[str], without the program name
    Args,
    /// (s) -> s?
    Env,
    /// () -> i: 32 random bits from the system, fit for secrets; -1 if it has no source of them
    Entropy,
    /// (i code): flushes and ends the process
    Exit,
    /// (s message): panic
    Panic,
    /// (i position): the program is at `file << 20 | line`. A panic at a position inside the library
    /// shows this one instead.
    SiteSet,
    /// (C error, i position): the error is about to be raised there; 0 = at the last `SiteSet`.
    /// Negative: keeps the position if this error was the last one given to `SiteRaise`. Only the low 32 bits are a
    /// position; if they are 0 it is that of the current call into the library.
    SiteRaise,
    /// (C error) -> s: "path:line" if this error was the last one given to `SiteRaise`, otherwise ""
    SiteOf,
    /// (C error) -> i: the same as a position for `SiteRaise`, otherwise 0
    SiteAt,
}
