//! Abstract syntax tree.
//!
//! The parser produces *canonical* names: every localized keyword is gone and
//! `cetak x`, `print x` and `print(x)` all become a call to the name `print`.

use crate::source::{FileId, Span};
use std::rc::Rc;

pub type Block = Vec<Stmt>;

#[derive(Clone, Debug)]
pub struct Module {
    pub file: FileId,
    pub body: Block,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Ident {
    pub name: Rc<str>,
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
    /// `a = b = value` has two targets. Targets: Name, Attr, Index, Slice, Tuple/List of targets.
    Assign { targets: Vec<Expr>, value: Expr },
    AugAssign { op: BinOp, target: Expr, value: Expr },
    If { branches: Vec<(Expr, Block)>, orelse: Option<Block> },
    While { cond: Expr, body: Block },
    /// `target` is a Name or a Tuple of names (possibly nested).
    For { target: Expr, iter: Expr, body: Block },
    Match { subject: Expr, arms: Vec<MatchArm> },
    Return(Option<Expr>),
    /// `yield e`; alone it stands for `yield none`. Makes the function a generator.
    Yield(Option<Expr>),
    /// `yield from e`
    YieldFrom(Expr),
    Break,
    Continue,
    Pass,
    /// `raise` alone (inside `except`) re-raises the current error.
    Raise(Option<Expr>),
    Try { body: Block, handlers: Vec<Handler>, finally: Option<Block> },
    /// `del d[k]`, `del xs[i]`
    Del(Expr),
    Assert { cond: Expr, msg: Option<Expr> },
    /// `global a, b`
    Global(Vec<Ident>),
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
    /// `Circle(r)`, `Shape.Circle(r)`, `Shape.Empty`, or a class name `Dog(d)` for type tests.
    Variant { path: Vec<Ident>, args: Option<Vec<Pattern>> },
    Tuple(Vec<Pattern>),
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
    pub body: Block,
    /// `export def ...`
    pub export: bool,
    /// `@static` and friends.
    pub decorators: Vec<Ident>,
    pub doc: Option<String>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: Ident,
    pub ty: Option<TypeExpr>,
    pub default: Option<Expr>,
}

#[derive(Clone, Debug)]
pub struct ClassDef {
    pub name: Ident,
    pub generics: Vec<Ident>,
    /// `class` (reference type) or `struct` (value type, no inheritance).
    pub is_struct: bool,
    pub base: Option<TypeExpr>,
    pub fields: Vec<FieldDef>,
    /// `const MAX: int = 10` in the class body.
    pub consts: Vec<(Ident, Option<TypeExpr>, Expr)>,
    pub methods: Vec<Rc<FuncDef>>,
    pub doc: Option<String>,
    pub span: Span,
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
    pub doc: Option<String>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct VariantDef {
    pub name: Ident,
    /// Payload fields. The name is `None` for `Circle(float)`.
    pub fields: Vec<(Option<Ident>, TypeExpr)>,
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
    Name(Rc<str>),
    List(Vec<Expr>),
    Tuple(Vec<Expr>),
    Set(Vec<Expr>),
    Dict(Vec<(Expr, Expr)>),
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
}

#[derive(Clone, Debug)]
pub enum LambdaBody {
    Expr(Box<Expr>),
    Block(Rc<Block>),
}

#[derive(Clone, Debug)]
pub enum FPart {
    Lit(Rc<str>),
    /// `{expr:spec}`; `spec` is the raw text after `:`, without nested fields.
    Expr { expr: Expr, spec: Option<Rc<str>> },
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
