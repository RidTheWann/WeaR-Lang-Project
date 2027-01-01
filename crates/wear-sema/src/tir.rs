//! Checked but not yet final code: like the IR, but types may still contain inference variables,
//! calls name function instances, and type-directed operations (`==`, `str()`, ...) are not
//! expanded. `lower.rs` turns it into the IR once every type is known.

use crate::decls::{ExtId, GlobId};
use crate::ty::Ty;
use std::rc::Rc;
use wear_ir::{BinOp, Builtin, UnOp};
use wear_syntax::source::Span;

macro_rules! id {
    ($($name:ident),*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);
        impl $name {
            pub fn ix(self) -> usize { self.0 as usize }
        }
    )*};
}
id!(InstId, VarId, LamId);

pub type TBlock = Vec<TStmt>;

#[derive(Clone, Debug)]
pub struct TStmt {
    pub kind: TS,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum TS {
    /// Explicit declaration (`var`, loop variables, temporaries). Variables made by plain
    /// assignment have no `Let`; lowering places it.
    Let(VarId, Option<TExpr>),
    Assign(TExpr, TExpr),
    OpAssign(TExpr, BinOp, TExpr),
    StrAppend(TExpr, TExpr),
    Expr(TExpr),
    If(TExpr, TBlock, TBlock),
    Loop { cond: TExpr, body: TBlock, step: TBlock },
    ForRange { var: VarId, start: TExpr, end: TExpr, step: i64, body: TBlock },
    Break,
    Continue,
    Return(Option<TExpr>),
    Yield(TExpr),
    /// Only inside coroutines: gives control back to the loop that runs them.
    Pause,
    Raise(TExpr),
    Try { body: TBlock, catches: Vec<TCatch>, finally: Option<TBlock> },
    Block(TBlock),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stop {
    /// The text is the key.
    Key,
    Index,
    Zero,
    /// The text is the one behind the condition, or empty.
    Assert,
    /// A list with the wrong number of elements for `a, b = xs`, `chr(-1)`, `xs[::0]`, `1 << -1`, `math.sqrt(-1)`.
    Value,
    /// `ord("ab")`
    Type,
    /// `math.exp(1000)`, `10.0 ** 400`
    Overflow,
    /// A dict or set that the body of a loop over it changes.
    Runtime,
}

#[derive(Clone, Debug)]
pub struct TCatch {
    pub class: Ty,
    pub var: Option<VarId>,
    pub body: TBlock,
}

#[derive(Clone, Debug)]
pub struct TExpr {
    pub kind: TK,
    pub ty: Ty,
    pub span: Span,
}

/// Comparison that is not a plain machine comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug)]
pub enum TK {
    /// Stands for an expression with an error.
    Error,
    Int(i128),
    Float(f64),
    Bool(bool),
    Str(Rc<str>),
    None,
    /// Natural zero value (0, "", [], none ...). `Let` and `Assign` with it do nothing when the
    /// type has none; the rules for `__init__` guarantee that the place is assigned before it is read.
    Zero,
    Some(Box<TExpr>),
    Var(VarId),
    Global(GlobId),
    /// A plain function used as a value.
    Func(InstId),
    /// Closure creation; the lambda may still wait for its parameter types.
    Lambda(LamId),
    Unary(UnOp, Box<TExpr>),
    /// Both operands have the same primitive type.
    Binary(BinOp, Box<TExpr>, Box<TExpr>),
    And(Box<TExpr>, Box<TExpr>),
    Or(Box<TExpr>, Box<TExpr>),
    Cond(Box<TExpr>, Box<TExpr>, Box<TExpr>),
    Block(TBlock, Box<TExpr>),
    /// Numeric conversion to the type of the node; nothing happens when the types are equal.
    Cast(Box<TExpr>),
    Upcast(Box<TExpr>),
    Downcast(Box<TExpr>),
    /// The same where only an earlier test says so.
    DowncastChecked(Box<TExpr>),
    IsInstance(Box<TExpr>, Ty),
    IsNone(Box<TExpr>),
    Unwrap(Box<TExpr>, bool),
    /// Direct call.
    Call(InstId, Vec<TExpr>),
    /// Method call on a class instance; virtual when some subclass overrides the method.
    CallMethod(InstId, Vec<TExpr>),
    CallClosure(Box<TExpr>, Vec<TExpr>),
    CallExtern(ExtId, Vec<TExpr>),
    Builtin(Builtin, Vec<TExpr>),
    /// Stops the program with this text, or raises the error where one is caught (`raising.rs`).
    Stop(Stop, Box<TExpr>),
    /// Whether `Stop` with this kind raises the error here.
    Raises(Stop),
    /// New instance; fields unassigned.
    New,
    StructLit(Vec<TExpr>),
    EnumLit(u32, Vec<TExpr>),
    TupleLit(Vec<TExpr>),
    ListLit(Vec<TExpr>),
    SetLit(Vec<TExpr>),
    DictLit(Vec<(TExpr, TExpr)>),
    Field(Box<TExpr>, u32),
    TupleField(Box<TExpr>, u32),
    EnumTag(Box<TExpr>),
    EnumField(Box<TExpr>, u32, u32),
    Index(Box<TExpr>, Box<TExpr>, bool),
    DictIndex(Box<TExpr>, Box<TExpr>),
    // ---- expanded by lowering, depending on the final types
    ToStr(Box<TExpr>),
    Repr(Box<TExpr>),
    Hash(Box<TExpr>),
    Cmp(Cmp, Box<TExpr>, Box<TExpr>),
    /// `+` on strings; flattened later.
    Concat(Vec<TExpr>),
    /// Value of a `print` call: no value.
    Print(Vec<TExpr>, bool),
    /// Value of `weak C` storage as `C?`.
    WeakRead(Box<TExpr>),
    /// `C?` to `weak C` storage.
    WeakMake(Box<TExpr>),
    /// Name of the static or dynamic type, `type(x)`.
    TypeName(Box<TExpr>),
    /// Only inside coroutines: the object of the function that runs.
    Own,
    /// Runs a generator up to its next `yield`; the type is `TyK::Step`.
    GenStep(Box<TExpr>),
    /// The element in a step that has one.
    StepValue(Box<TExpr>),
    /// A step with this element.
    Step(Box<TExpr>),
    /// `await c` on a coroutine: runs it to its end, with a pause of the function whenever it pauses.
    Await(Box<TExpr>),
}

impl TExpr {
    pub fn new(kind: TK, ty: Ty, span: Span) -> Self {
        TExpr { kind, ty, span }
    }
    pub fn error(span: Span) -> Self {
        TExpr { kind: TK::Error, ty: crate::ty::ERROR, span }
    }
    pub fn boxed(self) -> Box<TExpr> {
        Box::new(self)
    }

    /// An int literal or arithmetic on int literals.
    pub fn is_literal_int(&self) -> bool {
        match &self.kind {
            TK::Int(_) => true,
            TK::Unary(_, a) => a.is_literal_int(),
            TK::Binary(op, a, b) => !op.is_comparison() && a.is_literal_int() && b.is_literal_int(),
            _ => false,
        }
    }

    /// Can be evaluated twice, or not at all, without anybody noticing.
    pub fn is_simple(&self) -> bool {
        match &self.kind {
            TK::Int(_) | TK::Float(_) | TK::Bool(_) | TK::Str(_) | TK::None | TK::Var(_) | TK::Func(_) => true,
            TK::Upcast(a) | TK::Downcast(a) | TK::Unwrap(a, false) | TK::Cast(a) => a.is_simple(),
            _ => false,
        }
    }

    pub fn is_literal(&self) -> bool {
        matches!(self.kind, TK::Int(_) | TK::Float(_) | TK::Bool(_) | TK::Str(_) | TK::None)
    }
}

/// Walkers over the direct children, once for shared and once for mutable trees.
macro_rules! walkers {
    ($expr:ident, $stmt:ident, $iter:ident $(, $m:tt)?) => {
        /// Calls `f` on all direct child expressions and statements of an expression.
        pub fn $expr<'t>(e: &'t $($m)? TExpr, f: &mut dyn FnMut(&'t $($m)? TExpr), g: &mut dyn FnMut(&'t $($m)? TStmt)) {
            match &$($m)? e.kind {
                TK::Error
                | TK::Int(_)
                | TK::Float(_)
                | TK::Bool(_)
                | TK::Str(_)
                | TK::None
                | TK::Own
                | TK::Raises(_)
                | TK::Zero
                | TK::Var(_)
                | TK::Global(_)
                | TK::Func(_)
                | TK::Lambda(_)
                | TK::New => {}
                TK::Some(a)
                | TK::Unary(_, a)
                | TK::Cast(a)
                | TK::Upcast(a)
                | TK::Downcast(a)
                | TK::DowncastChecked(a)
                | TK::IsInstance(a, _)
                | TK::Stop(_, a)
                | TK::IsNone(a)
                | TK::Unwrap(a, _)
                | TK::Field(a, _)
                | TK::TupleField(a, _)
                | TK::EnumTag(a)
                | TK::EnumField(a, _, _)
                | TK::ToStr(a)
                | TK::Repr(a)
                | TK::Hash(a)
                | TK::WeakRead(a)
                | TK::WeakMake(a)
                | TK::TypeName(a)
                | TK::GenStep(a)
                | TK::StepValue(a)
                | TK::Step(a)
                | TK::Await(a) => f(a),
                TK::Binary(_, a, b)
                | TK::And(a, b)
                | TK::Or(a, b)
                | TK::Index(a, b, _)
                | TK::DictIndex(a, b)
                | TK::Cmp(_, a, b) => {
                    f(a);
                    f(b);
                }
                TK::Cond(a, b, c) => {
                    f(a);
                    f(b);
                    f(c);
                }
                TK::Block(ss, v) => {
                    ss.$iter().for_each(g);
                    f(v);
                }
                TK::Call(_, xs)
                | TK::CallMethod(_, xs)
                | TK::CallExtern(_, xs)
                | TK::Builtin(_, xs)
                | TK::StructLit(xs)
                | TK::EnumLit(_, xs)
                | TK::TupleLit(xs)
                | TK::ListLit(xs)
                | TK::SetLit(xs)
                | TK::Concat(xs)
                | TK::Print(xs, _) => xs.$iter().for_each(f),
                TK::CallClosure(c, xs) => {
                    f(c);
                    xs.$iter().for_each(f);
                }
                TK::DictLit(kvs) => kvs.$iter().for_each(|(k, v)| {
                    f(k);
                    f(v);
                }),
            }
        }

        /// Direct child expressions and blocks of a statement.
        pub fn $stmt<'t>(s: &'t $($m)? TStmt, f: &mut dyn FnMut(&'t $($m)? TExpr), b: &mut dyn FnMut(&'t $($m)? TBlock)) {
            match &$($m)? s.kind {
                TS::Let(_, v) => v.$iter().for_each(f),
                TS::Assign(p, v) | TS::OpAssign(p, _, v) | TS::StrAppend(p, v) => {
                    f(p);
                    f(v);
                }
                TS::Expr(e) | TS::Raise(e) => f(e),
                TS::If(c, x, y) => {
                    f(c);
                    b(x);
                    b(y);
                }
                TS::Loop { cond, body, step } => {
                    f(cond);
                    b(body);
                    b(step);
                }
                TS::ForRange { start, end, body, .. } => {
                    f(start);
                    f(end);
                    b(body);
                }
                TS::Break | TS::Continue | TS::Pause => {}
                TS::Return(e) => e.$iter().for_each(f),
                TS::Yield(e) => f(e),
                TS::Try { body, catches, finally } => {
                    b(body);
                    catches.$iter().for_each(|c| b(&$($m)? c.body));
                    finally.$iter().for_each(b);
                }
                TS::Block(x) => b(x),
            }
        }
    };
}
walkers!(walk_expr, walk_stmt, iter);
walkers!(walk_expr_mut, walk_stmt_mut, iter_mut, mut);

/// Calls `f` on every block inside `b`, also on those inside expressions, and on `b` itself. Closures are not entered.
pub fn each_block(b: &mut TBlock, f: &mut dyn FnMut(&mut TBlock)) {
    fn expr(e: &mut TExpr, f: &mut dyn FnMut(&mut TBlock)) {
        if let TK::Block(ss, x) = &mut e.kind {
            each_block(ss, f);
            return expr(x, f);
        }
        let mut inner = vec![];
        walk_expr_mut(e, &mut |x| inner.push(x), &mut |_| {});
        inner.into_iter().for_each(|x| expr(x, f));
    }
    for s in b.iter_mut() {
        let (mut es, mut bs) = (vec![], vec![]);
        walk_stmt_mut(s, &mut |e| es.push(e), &mut |b| bs.push(b));
        es.into_iter().for_each(|e| expr(e, f));
        bs.into_iter().for_each(|b| each_block(b, f));
    }
    f(b);
}

/// The variable in `{ if not set: raise UnboundLocalError(...); x }`, see `check/unset.rs`: still the same place.
pub fn behind_test(e: &TExpr) -> Option<&TExpr> {
    let TK::Block(ss, x) = &e.kind else { return None };
    let [TStmt { kind: TS::If(TExpr { kind: TK::Unary(UnOp::Not, set), .. }, then, _), .. }] = &ss[..] else { return None };
    let test = matches!(set.kind, TK::Var(_)) && matches!(then[..], [TStmt { kind: TS::Raise(_), .. }]);
    (test && matches!(x.kind, TK::Var(_) | TK::Global(_))).then_some(x)
}

/// The variable itself; the test whether it has a value goes to `out`.
pub fn tested_first(e: TExpr, out: &mut TBlock) -> TExpr {
    if behind_test(&e).is_none() {
        return e;
    }
    let TK::Block(ss, x) = e.kind else { unreachable!() };
    out.extend(ss);
    *x
}
