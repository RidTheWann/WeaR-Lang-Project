//! Abstract syntax tree.
//!
//! The parser produces *canonical* names: every localized keyword is gone and
//! `cetak x`, `print x` and `print(x)` all become a call to the name `print`.

use crate::marks::{Mark, Marks};
use crate::name::Name;
use crate::pack;
use crate::scan::Writes;
use crate::source::{FileId, Span};
use std::borrow::Cow;
use std::cell::{Cell, OnceCell};
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

pub type Block = Vec<Stmt>;

/// A documentation string without its indentation.
pub type Doc = Cow<'static, str>;

/// The body of a function. That of a library function is read when something looks at it, see [`pack`].
#[derive(Clone, Default)]
pub struct Code {
    block: OnceCell<Block>,
    packed: Option<pack::Place>,
    /// None: nobody has asked since the last change.
    marks: Cell<Option<Marks>>,
    writes: OnceCell<Rc<Writes>>,
}

impl Code {
    pub(crate) fn packed(place: pack::Place) -> Code {
        Code { packed: Some(place), ..Code::default() }
    }

    /// What occurs in the code.
    pub fn marks(&self) -> Marks {
        self.marks.get().unwrap_or_else(|| {
            let found = Marks::of(self);
            self.marks.set(Some(found));
            found
        })
    }

    /// What happens to names and paths in the code.
    pub fn writes(&self) -> &Rc<Writes> {
        self.writes.get_or_init(|| Rc::new(Writes::of(self, !self.marks().has(Mark::TESTS))))
    }

    /// `yield` occurs in the code, functions inside excluded: it is that of a generator.
    pub fn yields(&self) -> bool {
        self.marks().own.has(Mark::YIELD)
    }

    /// `return <value>` occurs in it, functions inside excluded.
    pub fn returns_value(&self) -> bool {
        self.marks().own.has(Mark::RESULT)
    }

    /// The same for `try`.
    pub fn cleans_up(&self) -> bool {
        self.marks().own.has(Mark::TRY)
    }
}

impl Deref for Code {
    type Target = Block;
    #[inline]
    fn deref(&self) -> &Block {
        self.block.get_or_init(|| self.packed.map_or(vec![], |p| p.read()))
    }
}

impl DerefMut for Code {
    fn deref_mut(&mut self) -> &mut Block {
        let _ = Code::deref(self);
        self.marks.set(None);
        self.writes.take();
        self.block.get_mut().expect("it has just been read")
    }
}

impl From<Block> for Code {
    fn from(b: Block) -> Code {
        Code { block: b.into(), ..Code::default() }
    }
}

impl From<Code> for Block {
    fn from(mut c: Code) -> Block {
        std::mem::take(&mut *c)
    }
}

impl<'a> IntoIterator for &'a Code {
    type Item = &'a Stmt;
    type IntoIter = std::slice::Iter<'a, Stmt>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut Code {
    type Item = &'a mut Stmt;
    type IntoIter = std::slice::IterMut<'a, Stmt>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl IntoIterator for Code {
    type Item = Stmt;
    type IntoIter = std::vec::IntoIter<Stmt>;
    fn into_iter(self) -> Self::IntoIter {
        Block::from(self).into_iter()
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

#[derive(Clone, Debug)]
pub struct Module {
    pub file: FileId,
    pub body: Block,
    /// The callees behind `|>` for which the program does not say where the value goes. It stands in front of the other
    /// arguments; only who knows the function can tell that it belongs behind the first one, as in `xs |> map(f)`.
    pub piped: Vec<Span>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Ident {
    pub name: Name,
    pub span: Span,
}

// ---------------------------------------------------------------- statements

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclKind {
    /// `x: int = 1` — annotated assignment without a keyword (function scoped, like `x = 1`).
    Bare,
    /// `var x = 1` / `let x = 1` — new variable in the current block, may shadow.
    Var,
    /// `const X = 1` — like `Var` but can never be assigned again.
    Const,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Expr(Expr),
    /// Declaration. `target` is a `Name` or (without `ty`) a `Tuple` of names. `Bare` declarations
    /// may also annotate a field: `self.items: list[int] = []` has an `Attr` target.
    Decl { kind: DeclKind, target: Expr, ty: Option<TypeExpr>, value: Option<Expr> },
    /// `a = b = value` has two targets. Targets: Name, Attr, Index, Slice, Tuple/List of targets, of
    /// which one may be a `Star`.
    Assign { targets: Vec<Expr>, value: Expr },
    AugAssign { op: BinOp, target: Expr, value: Expr },
    If { branches: Vec<(Expr, Block)>, orelse: Option<Block> },
    /// `orelse` runs when the loop ends without `break`.
    While { cond: Expr, body: Block, orelse: Option<Block> },
    /// `target` is a Name or a Tuple of names (possibly nested). In an `async for`, `iter` is an `AsyncIter`.
    For { target: Expr, iter: Expr, body: Block, orelse: Option<Block> },
    Match { subject: Expr, arms: Vec<MatchArm> },
    Return(Option<Expr>),
    /// `yield e`; alone it stands for `yield none`. Makes the function a generator.
    Yield(Option<Expr>),
    /// `yield from e`
    YieldFrom(Expr),
    Break,
    Continue,
    Pass,
    /// `raise` alone (inside `except`) re-raises the current error. The second value is the cause in
    /// `raise e from cause`.
    Raise(Option<Expr>, Option<Expr>),
    /// `orelse` runs when `body` raised nothing; its own errors do not reach the handlers.
    Try { body: Block, handlers: Vec<Handler>, orelse: Option<Block>, finally: Option<Block> },
    /// `del d[k]`, `del xs[i]`
    Del(Expr),
    Assert { cond: Expr, msg: Option<Expr> },
    /// `global a, b`
    Global(Vec<Ident>),
    /// `nonlocal a, b`: they are variables of the functions around this one.
    Nonlocal(Vec<Ident>),
    Import(Import),
    Func(Rc<FuncDef>),
    Class(Rc<ClassDef>),
    Enum(Rc<EnumDef>),
    Extern(Rc<ExternDef>),
    /// `extend list[T]:` — adds methods to an existing type.
    Extend(Rc<ExtendDef>),
    /// `type Grid = list[list[int]]`
    TypeAlias { name: Ident, generics: Vec<Ident>, ty: TypeExpr },
    /// `alias cetak = print` — second name for a function, standard library only.
    Alias { name: Ident, target: Ident },
}

#[derive(Clone, Debug)]
pub struct Handler {
    /// `except A, B as e:`; empty means "any error".
    pub types: Vec<TypeExpr>,
    pub name: Option<Ident>,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct MatchArm {
    /// Alternatives separated by `|`.
    pub patterns: Vec<Pattern>,
    pub guard: Option<Expr>,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum PatternKind {
    /// `_`
    Wildcard,
    /// A lone name. Sema decides: a payload-free variant of the subject enum, else a new binding.
    Name(Ident),
    /// Literal: int, float, str, bool, none (possibly negated number).
    Literal(Expr),
    /// `Circle(r)`, `Shape.Circle(r)`, `Shape.Empty`, a data class `Point(x, y)`, or any class name
    /// `Dog(d)` for type tests. `value`: a name with dots may also be a value, as in `case Config.LIMIT:`.
    Variant { path: Vec<Ident>, args: Option<Vec<Pattern>>, value: Option<Box<Expr>> },
    Tuple(Vec<Pattern>),
    /// `[a, b, *rest]`; at most one `Rest`.
    List(Vec<Pattern>),
    /// `*rest` or `*_` inside a list or tuple pattern.
    Rest(Option<Ident>),
    /// `x=0` inside `Point(x=0)`
    Field(Ident, Box<Pattern>),
    /// `{"kind": "circle", "r": r}`: these keys exist and their values match. `**rest` is a `Rest` at the end with the key `None`.
    Dict(Vec<(Expr, Pattern)>),
    /// `1 | 2` inside another pattern; alternatives of a whole arm are in `MatchArm::patterns`.
    Or(Vec<Pattern>),
    /// `[x, y] as pair`
    As(Box<Pattern>, Ident),
}

#[derive(Clone, Debug)]
pub enum Import {
    /// `import math`, `import a.b as c`
    Module { path: Vec<Ident>, alias: Option<Ident> },
    /// `import "lib.wr"` — v1 style: every public name of the file enters the current scope.
    File { path: String, span: Span },
    /// `from math import sqrt, pi as p`, `from m import *` (`names` empty = star)
    From { path: Vec<Ident>, names: Vec<(Ident, Option<Ident>)> },
}

// -------------------------------------------------------------- declarations

#[derive(Clone, Debug)]
pub struct FuncDef {
    pub name: Ident,
    /// `def first[T](xs: list[T]) -> T`
    pub generics: Vec<Ident>,
    /// Methods list `self` as an ordinary first parameter without a type.
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Code,
    /// `export def ...`
    pub export: bool,
    /// `@static` and friends, outermost first.
    pub decorators: Vec<Decorator>,
    /// Name of the class parameter of a `@classmethod`; it is not among `params`.
    pub cls: Option<Ident>,
    /// `async def`
    pub is_async: bool,
    pub doc: Option<Doc>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: Ident,
    /// `*args: int` has the type `list[int]`, `*args` the type `list`.
    pub ty: Option<TypeExpr>,
    pub default: Option<Expr>,
    /// `*args`: takes all further positional arguments.
    pub star: bool,
    /// Follows `*` or `*args`: can only be given by name.
    pub named: bool,
    /// `**options: int`: takes all further arguments with names. Its type is `dict[str, int]`, that of
    /// `**options` is `dict`; its default is an empty dict.
    pub rest: bool,
}

/// `@name`, `@module.name`, `@name(args)`
#[derive(Clone, Debug)]
pub struct Decorator {
    pub expr: Expr,
    pub span: Span,
}

impl Decorator {
    /// The dotted name, without the arguments.
    pub fn path(&self) -> String {
        fn dotted(e: &Expr) -> String {
            match &e.kind {
                ExprKind::Name(n) => n.to_string(),
                ExprKind::Attr { obj, name, .. } => format!("{}.{}", dotted(obj), name.name),
                ExprKind::Call { callee, .. } => dotted(callee),
                _ => String::new(),
            }
        }
        dotted(&self.expr)
    }

    /// The arguments; none for a bare name.
    pub fn args(&self) -> &[Arg] {
        match &self.expr.kind {
            ExprKind::Call { args, .. } => args,
            _ => &[],
        }
    }
}

#[derive(Clone, Debug)]
pub struct ClassDef {
    pub name: Ident,
    pub generics: Vec<Ident>,
    /// `class` (reference type) or `struct` (value type, no inheritance).
    pub is_struct: bool,
    pub base: Option<TypeExpr>,
    /// `class Button(Widget, Clickable)`: the base classes after the first one.
    pub more: Vec<TypeExpr>,
    /// `ABC`, `Protocol` and `Generic`, with the number of base classes before each: only `__mro__` tells of them.
    pub unsaid: Vec<(usize, Name)>,
    /// `class Csv(Exporter, name="csv")`: for `__init_subclass__` of the base class.
    pub options: Vec<Arg>,
    /// `class Drawable(Protocol)`
    pub protocol: bool,
    pub fields: Vec<FieldDef>,
    /// `const MAX: int = 10` in the class body.
    pub consts: Vec<(Ident, Option<TypeExpr>, Expr)>,
    pub methods: Vec<Rc<FuncDef>>,
    pub decorators: Vec<Decorator>,
    pub doc: Option<Doc>,
    pub span: Span,
}

impl ClassDef {
    /// All base classes in the order of the program.
    pub fn bases(&self) -> impl Iterator<Item = &TypeExpr> {
        self.base.iter().chain(&self.more)
    }
}

#[derive(Clone, Debug)]
pub struct FieldDef {
    pub name: Ident,
    /// `hp = 100` in a class body has no type.
    pub ty: Option<TypeExpr>,
    pub default: Option<Expr>,
}

#[derive(Clone, Debug)]
pub struct EnumDef {
    pub name: Ident,
    pub generics: Vec<Ident>,
    pub variants: Vec<VariantDef>,
    pub methods: Vec<Rc<FuncDef>>,
    pub doc: Option<Doc>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct VariantDef {
    pub name: Ident,
    /// Payload fields. The name is `None` for `Circle(float)`.
    pub fields: Vec<(Option<Ident>, TypeExpr)>,
    /// Other names: `CRIMSON = 1` after `RED = 1` in a Python enum.
    pub also: Vec<Ident>,
}

impl VariantDef {
    pub fn is_named(&self, n: &str) -> bool {
        *self.name.name == *n || self.also.iter().any(|a| *a.name == *n)
    }
}

#[derive(Clone, Debug)]
pub struct ExternDef {
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    /// C symbol, if callable from the native target.
    pub c: Option<String>,
    /// JavaScript expression that evaluates to a function, if callable from js/wasm.
    pub js: Option<String>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ExtendDef {
    pub ty: TypeExpr,
    pub methods: Vec<Rc<FuncDef>>,
    pub span: Span,
}

// --------------------------------------------------------------------- types

#[derive(Clone, Debug)]
pub struct TypeExpr {
    pub kind: TypeExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum TypeExprKind {
    /// `int`, `list[int]`, `game.Color`
    Name { path: Vec<Ident>, args: Vec<TypeExpr> },
    /// `T?`
    Optional(Box<TypeExpr>),
    /// `fn(int, str) -> bool`
    Func { params: Vec<TypeExpr>, ret: Option<Box<TypeExpr>> },
    /// `(int, str)`
    Tuple(Vec<TypeExpr>),
    /// `weak Node`
    Weak(Box<TypeExpr>),
}

// --------------------------------------------------------------- expressions

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

/// Name of the function that `(yield v)` inside an expression calls, with the value if there is one.
pub const YIELD: &str = "yield ";
/// The same for `yield from v`.
pub const YIELD_FROM: &str = "yield from ";

/// `test "adds": ...` is a function with this in front of its name.
pub const TEST: &str = "test ";

#[derive(Clone, Debug)]
pub enum ExprKind {
    /// Magnitude only; a leading minus is `Unary(Neg, ..)`.
    Int(u64),
    Float(f64),
    Str(Rc<str>),
    /// f"..." pieces in order.
    FString(Vec<FPart>),
    Bool(bool),
    None,
    /// `self`/`diri` is the name `self`.
    Name(Name),
    List(Vec<Expr>),
    Tuple(Vec<Expr>),
    Set(Vec<Expr>),
    /// An entry without a key is `**value`.
    Dict(Vec<(Option<Expr>, Expr)>),
    /// `*xs` in a call, a list, set or tuple literal, or an assignment target.
    Star(Box<Expr>),
    /// `name := value`
    Walrus { name: Ident, value: Box<Expr> },
    ListComp { elt: Box<Expr>, clauses: Vec<CompClause> },
    SetComp { elt: Box<Expr>, clauses: Vec<CompClause> },
    DictComp { key: Box<Expr>, value: Box<Expr>, clauses: Vec<CompClause> },
    /// `(e for x in xs)`, also as an argument without own parentheses: a generator.
    GenExp { elt: Box<Expr>, clauses: Vec<CompClause> },
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    /// `a < b <= c` → first = a, rest = [(Lt, b), (Le, c)]. Always at least one entry.
    Compare(Box<Expr>, Vec<(CmpOp, Expr)>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    /// `then if cond else other`
    Cond { cond: Box<Expr>, then: Box<Expr>, other: Box<Expr> },
    /// `a ?? b`
    Coalesce(Box<Expr>, Box<Expr>),
    /// `x!` — value of an optional, panics when it is none.
    Unwrap(Box<Expr>),
    /// `x is Dog` / `x is not Dog` where the right side is a type name; `x is none` is a Compare(Is).
    Call { callee: Box<Expr>, args: Vec<Arg> },
    /// `obj.name`, or `obj?.name` when `optional`.
    Attr { obj: Box<Expr>, name: Ident, optional: bool },
    Index { obj: Box<Expr>, index: Box<Expr> },
    Slice { obj: Box<Expr>, lo: Option<Box<Expr>>, hi: Option<Box<Expr>>, step: Option<Box<Expr>> },
    /// `lambda x, y: x + y`, `x => x + 1`, `(x: int, y) => { ... }`
    Lambda { params: Vec<Param>, body: LambdaBody },
    /// `await e`
    Await(Box<Expr>),
    /// What an `async for` runs through; stands only behind `in`.
    AsyncIter(Box<Expr>),
}

#[derive(Clone, Debug)]
pub enum LambdaBody {
    Expr(Box<Expr>),
    Block(Rc<Block>),
}

#[derive(Clone, Debug)]
pub enum FPart {
    Lit(Rc<str>),
    /// `{expr:spec}`; `spec` is the raw text after `:`.
    Expr { expr: Expr, spec: Option<Rc<str>> },
    /// `{expr:>{width}}`: a format with fields of its own, given as an `FString`.
    Computed { expr: Expr, spec: Expr },
}

#[derive(Clone, Debug)]
pub enum CompClause {
    For { target: Expr, iter: Expr },
    If(Expr),
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub name: Option<Ident>,
    pub value: Expr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOp {
    Neg,
    Pos,
    BitNot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    /// `/` — always float
    Div,
    /// `div` — floor division
    FloorDiv,
    Mod,
    Pow,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,
    Is,
    IsNot,
}
