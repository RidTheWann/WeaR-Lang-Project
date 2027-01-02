//! Expressions: names, literals, attributes, indexing, conditions and narrowing.

use crate::attr_hooks::{hook, GET, HAS};
use super::andor::surely_bool;
use super::calls::{Av, CallArg};
use super::infer::none_as;
use super::spread::has_star;
use super::expected::Raised;
use super::*;
use wear_ir::{BinOp, Builtin, IntKind, UnOp};
use wear_syntax::ast::{CmpOp, Expr, ExprKind, FPart};
use wear_syntax::name::AsName;

/// Result of checking a condition.
pub struct Cond {
    pub expr: TExpr,
    pub yes: Flow,
    pub no: Flow,
    /// Decided at compile time (type tests on static types); the other branch is not checked.
    pub known: Option<bool>,
}

/// What a name refers to.
pub enum Res {
    Var(VarId),
    Fn(FnId),
    /// A local that is assigned further down; the place of that assignment.
    Later(Span),
    Entry(Entry),
    None,
}

/// Names of the types that need no declaration.
pub fn is_basic_type(n: &str) -> bool {
    const NAMES: &[&str] = &[
        "int", "i64", "bulat", "float", "f64", "desimal", "f32", "bool", "logika", "str", "string", "teks", "i8", "i16", "i32", "u8",
        "byte", "u16", "u32", "u64", "ptr", "jsval", "list", "daftar", "set", "himpunan", "dict", "kamus", "tuple",
    ];
    NAMES.contains(&n)
}

pub fn boolean(b: bool, span: Span) -> TExpr {
    TExpr::new(TK::Bool(b), BOOL, span)
}
pub fn int_lit(v: i128, span: Span) -> TExpr {
    TExpr::new(TK::Int(v), INT, span)
}
pub fn str_lit(s: &str, span: Span) -> TExpr {
    TExpr::new(TK::Str(s.into()), STR, span)
}
pub fn not(e: TExpr) -> TExpr {
    let span = e.span;
    match e.kind {
        TK::Bool(b) => boolean(!b, span),
        TK::Unary(UnOp::Not, inner) => *inner,
        _ => TExpr::new(TK::Unary(UnOp::Not, e.boxed()), BOOL, span),
    }
}
pub fn and(a: TExpr, b: TExpr) -> TExpr {
    let span = a.span.to(b.span);
    match (&a.kind, &b.kind) {
        (TK::Bool(true), _) => b,
        (_, TK::Bool(true)) => a,
        _ => TExpr::new(TK::And(a.boxed(), b.boxed()), BOOL, span),
    }
}
pub fn or(a: TExpr, b: TExpr) -> TExpr {
    let span = a.span.to(b.span);
    match (&a.kind, &b.kind) {
        (TK::Bool(false), _) => b,
        (_, TK::Bool(false)) => a,
        _ => TExpr::new(TK::Or(a.boxed(), b.boxed()), BOOL, span),
    }
}
pub fn binary(op: BinOp, a: TExpr, b: TExpr) -> TExpr {
    let span = a.span.to(b.span);
    let ty = if op.is_comparison() { BOOL } else { a.ty };
    TExpr::new(TK::Binary(op, a.boxed(), b.boxed()), ty, span)
}
pub fn builtin(b: Builtin, args: Vec<TExpr>, ty: Ty, span: Span) -> TExpr {
    TExpr::new(TK::Builtin(b, args), ty, span)
}
pub fn is_none(e: TExpr) -> TExpr {
    let span = e.span;
    TExpr::new(TK::IsNone(e.boxed()), BOOL, span)
}

fn is_container(x: &Expr) -> bool {
    matches!(x.kind, ExprKind::List(_) | ExprKind::Dict(_) | ExprKind::Set(_) | ExprKind::Tuple(_))
}

/// An element that takes another form where values of any kind are expected: `1.5 if half else 2`.
fn is_mixture(x: &Expr) -> bool {
    is_container(x) || matches!(x.kind, ExprKind::Cond { .. } | ExprKind::And(..) | ExprKind::Or(..))
}

/// The text of an index that has the same value as long as its variables have.
fn index_text(e: &TExpr, out: &mut Item) -> bool {
    use std::fmt::Write;
    let _ = match &e.kind {
        TK::Int(v) => write!(out.text, "{v}"),
        TK::Str(s) => write!(out.text, "{s:?}"),
        TK::Var(v) => {
            out.uses.push(Root::Var(*v));
            write!(out.text, "v{}", v.0)
        }
        TK::Global(g) => {
            out.uses.push(Root::Glob(*g));
            write!(out.text, "g{}", g.0)
        }
        TK::Binary(op @ (BinOp::Add | BinOp::Sub), a, b) => {
            out.text.push('(');
            if !index_text(a, out) {
                return false;
            }
            out.text.push(if *op == BinOp::Add { '+' } else { '-' });
            if !index_text(b, out) {
                return false;
            }
            write!(out.text, ")")
        }
        _ => return false,
    };
    true
}

pub fn unwrap(e: TExpr, ty: Ty, checked: bool) -> TExpr {
    let span = e.span;
    TExpr::new(TK::Unwrap(e.boxed(), checked), ty, span)
}
pub fn block(ss: TBlock, v: TExpr) -> TExpr {
    if ss.is_empty() {
        return v;
    }
    let (ty, span) = (v.ty, v.span);
    TExpr::new(TK::Block(ss, v.boxed()), ty, span)
}

/// `v`, which is known without `x`; `x` still runs if it does anything.
pub fn after(x: TExpr, v: TExpr) -> TExpr {
    if x.is_simple() {
        return v;
    }
    let span = x.span;
    block(vec![TStmt { kind: TS::Expr(x), span }], v)
}

impl<'a> Checker<'a> {
    pub fn expr(&mut self, e: &'a Expr, want: Option<Ty>) -> TExpr {
        let x = self.expr_raw(e, want, false);
        let x = self.rvalue(x);
        if self.numbers.members.is_empty() {
            return x;
        }
        self.kept_number(x, e.span, want)
    }

    /// Ints and floats that meet here stay what they are, see `numbers.rs`.
    fn kept_number(&mut self, x: TExpr, at: Span, want: Option<Ty>) -> TExpr {
        let is_number = |s: &Self, t: Ty| matches!(s.t.shallow(t), INT | FLOAT);
        let sure = self.numbers.members.get(&at).is_some_and(|g| self.numbers.sure.contains(g));
        if !sure || !is_number(self, x.ty) || want.is_some_and(|w| is_number(self, w) && !self.is_inferred(w)) {
            return x;
        }
        match self.program_json() {
            Some(json) => self.coerce(x, json, &Why::Value),
            None => x,
        }
    }

    /// An int that was made on purpose becomes a float here: from the next round on the place keeps both.
    pub(super) fn note_number(&mut self, at: Span, from: Ty, to: Ty) {
        if self.numbers.members.is_empty() || self.pass > super::widen::MAX_PASSES || self.t.shallow(from) != INT || self.t.shallow(to) != FLOAT {
            return;
        }
        if let Some(g) = self.numbers.members.get(&at) {
            self.start_again |= self.numbers.sure.insert(*g);
        }
    }

    /// Checks an expression and converts it to `ty`.
    pub fn expr_to(&mut self, e: &'a Expr, ty: Ty, why: &Why) -> TExpr {
        let x = self.expr(e, Some(ty));
        self.coerce(x, ty, why)
    }

    /// Reading a place: `weak` storage becomes an optional, an undecided literal type is fixed.
    pub(super) fn rvalue(&mut self, mut x: TExpr) -> TExpr {
        if let &TyK::Weak(c) = self.t.kind_ref(x.ty) {
            let ty = self.t.optional(c);
            let span = x.span;
            return TExpr::new(TK::WeakRead(x.boxed()), ty, span);
        }
        if self.t.lit_var(x.ty).is_some() && !x.is_literal_int() {
            x.ty = self.concrete(x.ty);
        }
        x
    }

    /// Like `expr`, but a narrowed variable keeps its declared type (for `x is none`, `x ?? y`).
    pub fn expr_wide(&mut self, e: &'a Expr) -> TExpr {
        let x = self.expr_raw(e, None, true);
        self.rvalue(x)
    }

    /// An expression whose value must exist.
    pub fn value(&mut self, e: &'a Expr, want: Option<Ty>) -> TExpr {
        let x = self.expr(e, want);
        self.require_value(x)
    }

    pub fn require_value(&mut self, x: TExpr) -> TExpr {
        if *self.t.kind_ref(x.ty) == TyK::Unit {
            return self.no_value(x);
        }
        x
    }

    /// A branch of `a if c else b` whose call gives no result: none, if the other branch has a value.
    fn branch_value(&mut self, x: TExpr, other: Ty) -> TExpr {
        let lenient = !self.strict && !self.cxr().env.is_std;
        if *self.t.kind_ref(x.ty) != TyK::Unit || !lenient && *self.t.kind_ref(other) != TyK::NoneT || matches!(self.t.kind_ref(other), TyK::Unit | TyK::Error) {
            return x;
        }
        let span = x.span;
        block(vec![TStmt { kind: TS::Expr(x), span }], TExpr::new(TK::None, NONE_T, span))
    }

    /// A call without a result where a value is needed. As in Python that is none, but hardly ever on purpose.
    pub(super) fn no_value(&mut self, x: TExpr) -> TExpr {
        let lenient = !self.strict && !self.cxr().env.is_std;
        let mut d = match lenient {
            true => Diag::warning(x.span, "this call returns no value, so there is only none here", "pemanggilan ini tidak mengembalikan nilai, jadi di sini hanya ada kosong"),
            false => Diag::error(x.span, "this call returns no value", "pemanggilan ini tidak mengembalikan nilai"),
        };
        let mut call = &x.kind;
        while let TK::Block(_, last) = call {
            call = &last.kind;
        }
        let called = match call {
            TK::Call(i, _) => match self.insts[i.ix()].kind {
                InstKind::Fn(f) => Some(self.d.func(f)),
                _ => None,
            },
            _ => None,
        };
        if let Some(f) = called {
            let name = f.name();
            d = match &**name {
                _ if !f.is_std => d.note(f.def.name.span, format!("`{name}` has no `return` with a value"), format!("`{name}` tidak punya `return` dengan nilai")),
                "sort" | "reverse" if f.has_self() => {
                    let other = if &**name == "sort" { "sorted" } else { "reversed" };
                    d.help(
                        format!("`{name}` changes the list itself: call it on a line of its own, or use `{other}(xs)`, which makes a new one"),
                        format!("`{name}` mengubah list itu sendiri: panggil di baris tersendiri, atau pakai `{other}(xs)` yang membuat list baru"),
                    )
                }
                _ if f.has_self() => d.help(
                    format!("`{name}` changes the object itself: call it on a line of its own and use the object afterwards"),
                    format!("`{name}` mengubah objek itu sendiri: panggil di baris tersendiri, lalu pakai objeknya"),
                ),
                _ => d,
            };
        }
        if !lenient {
            self.diag(d);
            return TExpr::error(x.span);
        }
        // `[handler(x) for handler in handlers]`: nobody knows whether they return something.
        let known = called.is_some() || !matches!(call, TK::CallClosure(..));
        if let TK::CallClosure(f, _) = call {
            self.note_asked(f.ty);
        }
        if known {
            self.diag(d);
        }
        let span = x.span;
        block(vec![TStmt { kind: TS::Expr(x), span }], TExpr::new(TK::None, NONE_T, span))
    }

    pub(super) fn expr_raw(&mut self, e: &'a Expr, want: Option<Ty>, wide: bool) -> TExpr {
        let span = e.span;
        if self.stack_low() {
            self.err(span, "this expression is nested too deeply", "ekspresi ini bersarang terlalu dalam");
            return TExpr::error(span);
        }
        let result = self.cx().result.take();
        let want = want.map(|w| self.literal_want(e, w));
        match &e.kind {
            ExprKind::Int(v) => self.int_literal(*v as i128, want, span),
            ExprKind::Float(v) => TExpr::new(TK::Float(*v), FLOAT, span),
            ExprKind::Str(s) => TExpr::new(TK::Str(s.clone()), STR, span),
            ExprKind::Bool(b) => boolean(*b, span),
            ExprKind::None => TExpr::new(TK::None, NONE_T, span),
            ExprKind::FString(parts) => self.fstring(parts, span),
            ExprKind::Name(n) => self.name_expr(e, n, want, wide),
            ExprKind::Attr { obj, name, optional } => self.attr_expr(e, obj, name, *optional, want, wide),
            ExprKind::List(xs) => self.in_table(span, |s| s.list_literal(xs, want, span)),
            ExprKind::Set(xs) => {
                let want = want.and_then(|w| self.expected(w, |k| if let TyK::Set(t) = k { Some(t) } else { None }));
                if has_star(xs) {
                    return self.star_set(xs, want, span);
                }
                let (items, t) = self.elements(xs, want, span);
                self.need_key(t, want.is_some(), span);
                let ty = self.t.set(t);
                TExpr::new(TK::SetLit(items), ty, span)
            }
            ExprKind::Dict(kvs) => self.in_table(span, |s| s.dict_literal(kvs, want, span)),
            ExprKind::Star(_) => {
                self.err(span, "`*` unpacks values only inside a list, tuple, set or call", "`*` hanya membongkar nilai di dalam list, tuple, set, atau pemanggilan");
                TExpr::error(span)
            }
            ExprKind::Walrus { name, value } => self.walrus(name, value, want, wide, span),
            ExprKind::Tuple(xs) if xs.is_empty() => {
                // `()` is a tuple of unknown length that happens to be empty.
                let Some(d) = self.d.scopes[0].get("__Tuple").and_then(|e| e.ty) else { return TExpr::error(span) };
                let ty = self.open_type(d, want, span);
                self.empty_tuple(ty, span)
            }
            ExprKind::Tuple(xs) if has_star(xs) => self.star_tuple(xs, span),
            ExprKind::Tuple(xs) => self.in_table(span, |s| s.tuple_literal(xs, want, span)),
            ExprKind::ListComp { elt, clauses } => {
                let want = want.and_then(|w| self.expected(w, |k| if let TyK::List(t) = k { Some(t) } else { None }));
                self.list_comp(elt, clauses, want, span)
            }
            ExprKind::SetComp { elt, clauses } => {
                let want = want.and_then(|w| self.expected(w, |k| if let TyK::Set(t) = k { Some(t) } else { None }));
                self.set_comp(elt, clauses, want, span)
            }
            ExprKind::DictComp { key, value, clauses } => {
                let want = want.and_then(|w| self.expected(w, |k| if let TyK::Dict(a, b) = k { Some((a, b)) } else { None }));
                self.dict_comp(key, value, clauses, want, span)
            }
            ExprKind::GenExp { elt, clauses } => {
                // Where a list is expected, it is built at once.
                match want.and_then(|w| self.expected(w, |k| if let TyK::List(t) = k { Some(t) } else { None })) {
                    Some(t) => self.list_comp(elt, clauses, Some(t), span),
                    None => self.gen_exp(elt, clauses, want, span),
                }
            }
            ExprKind::Unary(op, a) => self.unary(*op, a, want, span),
            ExprKind::Binary(op, a, b) => {
                use ast::BinOp::{BitAnd, BitOr, BitXor, Shl, Shr};
                // `x: float = a & 3`: the bits are still those of an int.
                let bits = matches!(op, BitAnd | BitOr | BitXor | Shl | Shr);
                let numeric = want.filter(|w| match self.t.get(*w) {
                    TyK::Int(_) => true,
                    TyK::Float(_) => !bits,
                    _ => false,
                });
                let hint = want.filter(|w| matches!(self.t.kind_ref(*w), TyK::List(_) | TyK::Set(_))).or(numeric);
                if *op == ast::BinOp::Add && hint.is_none() && [a, b].iter().any(|x| matches!(x.kind, ExprKind::List(_))) {
                    let (x, y) = self.list_operands(a, b);
                    return self.binary(*op, x, y, span);
                }
                if let (ast::BinOp::Mod, ExprKind::Str(s)) = (op, &a.kind) {
                    return self.percent(s, b, a.span, span);
                }
                if matches!(op, BitAnd | BitOr | BitXor | ast::BinOp::Sub) && (self.is_view(a) || self.is_view(b)) {
                    let (x, y) = (self.value(a, None), self.value(b, None));
                    let (x, y) = self.views(a, x, b, y, None);
                    return self.binary(*op, x, y, span);
                }
                let x = self.value(a, hint);
                let x = if *op == ast::BinOp::Mod { self.sure_text(x, Use::Other("unsupported operand type(s) for %: 'NoneType'".into())) } else { x };
                if *op == ast::BinOp::Mod && *self.t.kind_ref(x.ty) == TyK::Str {
                    return match self.constant_text(a, &x) {
                        Some(text) => self.percent(&text, b, a.span, span),
                        None => self.percent_later(x, b, span),
                    };
                }
                let y = self.value(b, hint);
                self.binary(*op, x, y, span)
            }
            ExprKind::Compare(a, rest) => self.compare(e, a, rest),
            ExprKind::And(a, b) | ExprKind::Or(a, b) => {
                // `return i == n or can(i + 1)` in `can`
                let is_bool = |e: &Expr| matches!(e.kind, ExprKind::Compare(..) | ExprKind::Not(_) | ExprKind::Bool(_));
                if result.is_some() && (is_bool(a) || is_bool(b)) {
                    self.result_type(BOOL);
                }
                self.and_or(e, a, b, matches!(e.kind, ExprKind::And(..)), want)
            }
            ExprKind::Not(_) => {
                let c = self.cond(e);
                self.cx().flow = c.yes.join(c.no);
                c.expr
            }
            ExprKind::Cond { cond, then, other } => self.cond_expr(cond, then, other, want, result, span),
            ExprKind::Coalesce(a, b) => self.coalesce(a, b, want, span),
            ExprKind::Unwrap(a) => {
                let x = self.expr_wide(a);
                match self.kind(x.ty) {
                    TyK::Optional(t) => {
                        let known = self.path_of(&x).is_some_and(|p| !p.has_item() && self.cxr().flow.narrow.iter().any(|n| n.0 == p));
                        let r = unwrap(x, t, !known);
                        if let Some(p) = self.path_of(&r) {
                            self.set_narrow(p, t);
                        }
                        r
                    }
                    TyK::NoneT => {
                        self.err(span, "this is always none", "ini selalu kosong");
                        TExpr::error(span)
                    }
                    _ => x,
                }
            }
            ExprKind::Call { callee, args } => {
                let x = self.call(e, callee, args, want);
                self.own_items(x, callee, want, span)
            }
            ExprKind::Index { obj, index } => self.index_expr(e, obj, index, want, wide),
            ExprKind::Slice { obj, lo, hi, step } => {
                self.slice_expr(obj, [lo, hi, step].map(|x| x.as_deref()), want, span)
            }
            ExprKind::Lambda { params, body } => self.lambda(LamSrc::Lambda { params, body }, want, span),
            ExprKind::Await(a) => self.await_expr(a, want, span),
            // The parser lets it stand only where a loop is made.
            ExprKind::AsyncIter(_) => TExpr::error(span),
        }
    }

    /// Operands of `+` when one is a list literal: its elements take the type of the other list, so
    /// that `names + [none]` and `[1] + scores` work.
    fn list_operands(&mut self, a: &'a Expr, b: &'a Expr) -> (TExpr, TExpr) {
        let start = self.moment();
        let x = self.value(a, None);
        let &TyK::List(l) = self.t.kind_ref(x.ty) else {
            let y = self.value(b, None);
            return (x, y);
        };
        let middle = self.moment();
        let y = self.value(b, Some(x.ty));
        if self.cxr().diags.len() == middle.2 && self.t.shallow(y.ty) == self.t.shallow(x.ty) {
            return (x, y);
        }
        self.go_back(&middle);
        let y = self.value(b, None);
        let &TyK::List(r) = self.t.kind_ref(y.ty) else { return (x, y) };
        let (TyK::Optional(inner), false) = (self.t.get(r), matches!(self.t.kind_ref(l), TyK::Optional(_))) else {
            return (x, y);
        };
        if !matches!(a.kind, ExprKind::List(_)) || !self.t.unify(inner, l) {
            return (x, y);
        }
        let ty = self.settle(y.ty);
        if self.t.has_vars(ty) || self.t.has_error(ty) {
            return (x, y);
        }
        self.go_back(&start);
        (self.value(a, Some(ty)), self.value(b, Some(ty)))
    }

    pub(super) fn moment(&self) -> (Snapshot, Flow, usize) {
        (self.snapshot(), self.cxr().flow.clone(), self.cxr().diags.len())
    }

    /// Forgets everything that was checked since then.
    pub(super) fn go_back(&mut self, (snap, flow, diags): &(Snapshot, Flow, usize)) {
        self.rollback(snap);
        self.cx().flow = flow.clone();
        self.cx().diags.truncate(*diags);
    }

    /// An element after others of the type `common`. Where a literal may mix types, a list or dict inside that
    /// does not fit gets a type of its own: `{"sizes": [1, 2], "names": ["x"]}`.
    fn next_part(&mut self, x: &'a Expr, common: Option<Ty>, fixed: bool) -> TExpr {
        let v = self.next_value(x, common, fixed);
        self.note_part(x, v.ty);
        v
    }

    /// A function that is an argument with a name of a call that puts it into a dict
    pub(super) fn entry(&mut self, x: &'a Expr, common: Option<Ty>) -> TExpr {
        let function = common.is_some_and(|c| matches!(self.t.kind_ref(c), TyK::Func(..)));
        if function { self.next_value(x, common, false) } else { self.value(x, common) }
    }

    fn next_value(&mut self, x: &'a Expr, common: Option<Ty>, fixed: bool) -> TExpr {
        if let Some(json) = self.any_kind_of_function(x).filter(|_| !fixed) {
            return self.value(x, Some(json));
        }
        let is_literal = is_mixture(x);
        if let (Some(TyK::Func(ps, r)), false) = (common.map(|c| self.t.get(c)), fixed) {
            // `{"add": add, "neg": neg}` with another number of parameters
            if self.takes_other_count(x, ps.len()) {
                return self.value(x, None);
            }
            // `{"add": add, "div": div}`: functions with the same parameters may give other results.
            if self.can_be_any(r) && self.t.open_var(r).is_none() {
                if !self.is_data(r) {
                    let before = self.moment();
                    let v = self.value(x, common);
                    if !self.failed_since(&before) {
                        return v;
                    }
                    self.go_back(&before);
                }
                let r = self.t.fresh();
                let hint = self.t.func(ps.to_vec(), r);
                return self.value(x, Some(hint));
            }
        }
        // `["x", row[0] if row else row[1]]`: a value of any kind must not be made a text.
        let either = matches!(x.kind, ExprKind::Cond { .. } | ExprKind::And(..) | ExprKind::Or(..));
        if !fixed && either && common.is_some_and(|c| matches!(self.t.kind_ref(c), TyK::Str | TyK::Int(_) | TyK::Float(_) | TyK::Bool)) {
            return self.value(x, None);
        }
        let Some(want) = common.filter(|_| !fixed && is_literal) else { return self.value(x, common) };
        if self.mixed_type().is_none() {
            let before = self.mistakes();
            let v = self.value(x, common);
            if self.mistakes() > before && self.can_be_any(want) {
                self.wants_mix.insert(self.cxr().env.module);
            }
            return v;
        }
        self.value_or_other(x, common)
    }

    /// `x` is a function that cannot be called with `n` arguments.
    fn takes_other_count(&mut self, x: &'a Expr, n: usize) -> bool {
        let (least, most) = match &x.kind {
            ExprKind::Lambda { params, .. } => (params.iter().filter(|p| p.default.is_none() && !p.star).count(), params.len()),
            ExprKind::Name(_) | ExprKind::Attr { .. } => match self.any_params(&super::things::AnyFn::Expr(x)) {
                Some(ps) => (ps.iter().filter(|p| !p.optional && !p.star && !p.rest).count(), ps.len()),
                None => return false,
            },
            _ => return false,
        };
        !self.strict && (n < least || n > most)
    }

    /// The value as a `want`, or with its own type if it is none.
    pub(super) fn value_or_other(&mut self, x: &'a Expr, want: Option<Ty>) -> TExpr {
        let before = self.moment();
        let v = self.value(x, want);
        if !self.cxr().diags[before.2..].iter().any(Diag::is_error) {
            return v;
        }
        self.go_back(&before);
        self.value(x, None)
    }

    /// What a container literal should become where a type with `__from__` is expected: the type of
    /// the parameter of `__from__`; for `Json` a container of Json values, so that they may be mixed.
    fn literal_want(&mut self, e: &Expr, want: Ty) -> Ty {
        let (list, dict) = match &e.kind {
            ExprKind::List(_) | ExprKind::ListComp { .. } => (true, false),
            ExprKind::Dict(_) | ExprKind::DictComp { .. } => (false, true),
            ExprKind::Tuple(_) | ExprKind::Set(_) | ExprKind::SetComp { .. } => (false, false),
            _ => return want,
        };
        let target = self.expected(want, |k| if let TyK::Nom(..) = k { Some(()) } else { None }).map(|_| match self.t.get(want) {
            TyK::Optional(t) => t,
            _ => want,
        });
        let Some((f, owner)) = target.and_then(|t| self.from_hook(t)) else { return want };
        let is_std = self.d.func(f).is_std;
        if let Some(param) = self.hook_param(f, owner) {
            param
        } else if !is_std || matches!(self.t.kind_ref(owner), TyK::Nom(_, args) if !args.is_empty()) {
            // The elements of `frozenset` come from the argument alone.
            want
        } else if list {
            // The elements of a `tuple[T, ...]` have its T, those of a `Json` are of that type again.
            let elem = self.long_tuple(owner).unwrap_or(owner);
            self.t.list(elem)
        } else if dict {
            // `{}` says nothing about its keys.
            let empty = matches!(&e.kind, ExprKind::Dict(items) if items.is_empty());
            let any = empty && self.is_json(owner) && self.is_placed(e.span);
            let key = if any { owner } else if empty { STR } else { self.t.fresh() };
            self.t.dict(key, owner)
        } else {
            want
        }
    }

    /// Takes a part out of the expected type, looking through optionals.
    pub fn expected<R>(&mut self, want: Ty, f: impl Fn(TyK) -> Option<R>) -> Option<R> {
        match self.t.get(want) {
            TyK::Optional(t) => f(self.t.get(t)),
            k => f(k),
        }
    }

    /// `none` on its own needs an optional type when it is stored.
    pub fn none_is_optional(&mut self, x: TExpr) -> TExpr {
        if *self.t.kind_ref(x.ty) != TyK::NoneT {
            return x;
        }
        let v = self.open(x.span, 0);
        let ty = self.t.optional(v);
        none_as(x, ty)
    }

    pub(super) fn int_literal(&mut self, v: i128, want: Option<Ty>, span: Span) -> TExpr {
        if v > i64::MAX as i128 || v < i64::MIN as i128 {
            match want.map(|w| self.t.get(w)) {
                Some(TyK::Int(IntKind::U64)) if v > 0 => {
                    let ty = self.t.int(IntKind::U64);
                    return TExpr::new(TK::Int(v), ty, span);
                }
                Some(TyK::Float(_)) => return TExpr::new(TK::Float(v as f64), FLOAT, span),
                _ => {}
            }
            self.diag(
                Diag::error(span, format!("{v} does not fit in `int`"), format!("{v} tidak muat dalam `int`"))
                    .help("use a `u64` or a float", "gunakan `u64` atau float"),
            );
            return TExpr::error(span);
        }
        let at = self.own_place(span);
        if self.cxr().promos.dynamic.contains(&at) || self.global_dynamic.contains(&at) {
            if let Some(json) = self.json_type() {
                return self.coerce(TExpr::new(TK::Int(v), INT, span), json, &Why::Value);
            }
        }
        let owner = Owner::Inst(self.cxr().inst.0);
        let ty = self.t.fresh_lit(Origin { span: at, owner });
        TExpr::new(TK::Int(v), ty, span)
    }

    // --------------------------------------------------------------- names

    pub fn resolve(&self, name: &(impl AsName + ?Sized)) -> Res {
        let name = name.as_name();
        let env = &self.cxr().env;
        for f in env.frames.iter().rev() {
            if f.globals.contains(&name) {
                break;
            }
            for s in f.scopes.iter().rev() {
                match s.get(&name) {
                    Some(Binding::Var(v)) => return Res::Var(*v),
                    Some(Binding::Fn(f)) => return Res::Fn(*f),
                    Some(Binding::Glob(g)) => return Res::Entry(Entry { var: Some(*g), ..Entry::default() }),
                    None => {}
                }
            }
            if let Some(span) = f.plain.get(&name) {
                return Res::Later(*span);
            }
        }
        if self.d.cls_names.contains(&name) {
            let class = env.generics.iter().rev().find(|g| g.0 == name).map(|g| self.t.kind_ref(g.1));
            if let Some(TyK::Nom(d, _)) = class {
                return Res::Entry(Entry { ty: Some(*d), ..Entry::default() });
            }
        }
        match self.d.lookup(env.module, &name) {
            Some(e) => {
                let mut e = e.into_owned();
                if name.starts_with("__") && !matches!(name.as_str(), crate::reflect::FROM_TABLE | crate::refusal::REFUSE | crate::rebind::FLOATS | crate::outlive::BOUND | "__slice_of") && !crate::test_blocks::LIBRARY.contains(&name.as_str()) && !env.is_std && e.funcs.iter().any(|f| self.d.func(*f).is_std) {
                    e.funcs = Funcs::None;
                }
                Res::Entry(e)
            }
            None => Res::None,
        }
    }

    /// The type is a class of the program with this method or field.
    fn has_member(&self, ty: Ty, name: &str) -> bool {
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return false };
        self.d.has_member(d, name)
    }

    pub fn unknown_name(&mut self, name: &str, span: Span, call: bool) -> TExpr {
        let mut names: Vec<Name> = self.d.visible_names(self.cxr().env.module);
        for f in &self.cxr().env.frames {
            f.scopes.iter().for_each(|s| names.extend(s.keys().cloned()));
        }
        let (en, id) = if call {
            (format!("unknown function `{name}`"), format!("fungsi `{name}` tidak dikenal"))
        } else {
            (format!("unknown name `{name}`"), format!("nama `{name}` tidak dikenal"))
        };
        let mut d = Diag::error(span, en, id);
        let own = self.cxr().env.self_ty.is_some_and(|t| self.has_member(t, name));
        if own {
            d = needs_self(d, name, call);
        } else if let Some(h) = python_only(name) {
            d = d.help(h.0, h.1);
        } else if let Some(b) = scan::best_match(name, names.iter().map(|n| &**n)) {
            d = d.help(format!("did you mean `{b}`?"), format!("maksud Anda `{b}`?"));
        } else if crate::modules::std_module_names().any(|m| m == name) {
            d = d.help(format!("write `import {name}` at the top of the file"), format!("tulis `impor {name}` di awal berkas"));
        } else if name == "self" {
            d = d.help("`self` exists only inside methods", "`self` (`diri`) hanya ada di dalam metode");
        }
        self.mistake(Raised::Name, false, format!("name '{name}' is not defined"), d, span)
    }

    pub(super) fn unassigned(&mut self, name: &str, span: Span, at: Option<Span>, ty: Option<Ty>, runs: bool) -> TExpr {
        let new = if runs { Diag::warning } else { Diag::error };
        if let Some((param, f)) = crate::lasting::default_of(name) {
            let d = new(
                span,
                format!("the default value of `{param}` may not exist yet when `{f}` is called"),
                format!("nilai bawaan `{param}` mungkin belum ada saat `{f}` dipanggil"),
            );
            self.diag(d.help(format!("it is made when the `def` of `{f}` runs: call `{f}` below it"), format!("nilai itu dibuat saat `def` dari `{f}` berjalan: panggil `{f}` di bawahnya")));
            return TExpr::error(span);
        }
        let mut d = new(span, format!("`{name}` may not have a value here"), format!("`{name}` mungkin belum bernilai di sini"));
        let declared = at.is_some_and(|at| self.only_declared(at));
        if let Some(at) = at.filter(|at| *at != span) {
            d = match declared {
                true => d.note(at, "it is declared here, without a value", "variabel ini dideklarasikan di sini, tanpa nilai"),
                false => d.note(at, "it is assigned here", "variabel ini diisi di sini"),
            };
        }
        // In a loop the line further down may have run in the round before.
        let later = at.is_some_and(|at| at.file == span.file && at.lo > span.lo) && self.cxr().loops.is_empty();
        let first = ty.and_then(|t| match self.t.get(t) {
            TyK::Int(_) => Some("0"),
            TyK::Var(_) if self.t.open_lit(t) => Some("0"),
            TyK::Float(_) => Some("0.0"),
            TyK::Bool => Some("False"),
            TyK::Str => Some("\"\""),
            TyK::List(_) => Some("[]"),
            TyK::Dict(..) => Some("{}"),
            _ => None,
        });
        d = match first {
            _ if later => d.help(
                format!("`{name}` gets its value only further down: move that line above this one"),
                format!("`{name}` baru diisi di bawah: pindahkan baris itu ke atas baris ini"),
            ),
            Some(v) if declared => d.help(format!("give it a value there, for example `= {v}`"), format!("beri nilai di sana, misalnya `= {v}`")),
            Some(v) => d.help(
                format!("write `{name} = {v}` above the `if` or the loop that assigns it, so that it has a value on every path"),
                format!("tulis `{name} = {v}` di atas `if` atau perulangan yang mengisinya, supaya selalu bernilai"),
            ),
            None => d.help("give it a value on every path before this point", "beri nilai di semua jalur sebelum titik ini"),
        };
        self.diag(d);
        TExpr::error(span)
    }

    /// The statement at `at` is `x: int`.
    pub(super) fn only_declared(&self, at: Span) -> bool {
        fn search(b: &ast::Block, at: Span) -> bool {
            b.iter().any(|s| match &s.kind {
                ast::StmtKind::Decl { target, value: None, .. } => target.span == at,
                ast::StmtKind::Func(f) => search(&f.body, at),
                ast::StmtKind::Class(c) => c.methods.iter().any(|m| search(&m.body, at)),
                _ => scan::child_blocks(s).any(|b| search(b, at)),
            })
        }
        search(&self.loaded.mods[self.cxr().env.module.0 as usize].ast.body, at)
    }

    /// Reads a variable, checking that it has a value.
    pub fn read_var(&mut self, v: VarId, span: Span, wide: bool) -> TExpr {
        let info = &self.cxr().vars[v.ix()];
        let (ty, name, at) = (info.ty, info.name.clone(), info.span);
        if !self.cxr().flow.has_var(v) {
            // Report it once.
            self.flow().set_var(v);
            if let Some(set) = self.may_be_unset(v, span) {
                self.unassigned(&name, span, Some(at), Some(ty), true);
                let place = TExpr::new(TK::Var(v), ty, span);
                return self.or_unset(set, place, &name);
            }
            if self.t.open_var(ty).is_some() {
                self.t.unify(ty, ERROR);
            }
            return self.unassigned(&name, span, Some(at), Some(ty), false);
        }
        if *self.t.kind_ref(ty) == TyK::NoneT {
            return TExpr::new(TK::None, NONE_T, span);
        }
        let place = TExpr::new(TK::Var(v), ty, span);
        if wide { place } else { self.narrowed(place) }
    }

    /// The code being checked is the top level of the module that owns `g`.
    pub(super) fn at_top_level(&self, g: GlobId) -> bool {
        let c = self.cxr();
        c.env.frames.len() == 1
            && matches!(self.insts[c.inst.ix()].kind, InstKind::Module(m) if m == self.d.globals[g.ix()].module)
            && c.env.module == self.d.globals[g.ix()].module
    }

    pub fn read_global(&mut self, g: GlobId, span: Span, wide: bool) -> TExpr {
        if let Some(l) = &self.globals[g.ix()].literal {
            return TExpr { span, ..l.clone() };
        }
        let decl = &self.d.globals[g.ix()];
        let (name, at, in_funcs) = (decl.name.clone(), decl.span, decl.assigned_in_funcs);
        let flow = &self.cxr().flow;
        if self.at_top_level(g) && !in_funcs && !flow.dead && !flow.globs.contains(g.ix()) {
            self.flow().globs.insert(g.ix());
            let ty = self.globals[g.ix()].ty;
            let set = self.may_be_unset_global(g, span);
            let e = self.unassigned(&name, span, Some(at), Some(ty), set.is_some());
            return match set {
                Some(set) => self.or_unset(set, TExpr::new(TK::Global(g), ty, span), &name),
                None => e,
            };
        }
        if !self.at_top_level(g) {
            self.read_in_fns.insert(g);
        }
        let ty = self.globals[g.ix()].ty;
        if self.t.open_var(ty).is_some() && !self.cxr().skipping {
            if self.put_off(ty, span) {
                return TExpr::error(span);
            }
            self.diag(
                Diag::error(
                    span,
                    format!("the type of global `{name}` is not known yet"),
                    format!("tipe variabel global `{name}` belum diketahui"),
                )
                .note(at, "it gets its value here, which runs later", "nilainya diisi di sini, yang dijalankan belakangan")
                .help(
                    format!("move the assignment up, or annotate it: `{name}: int = ...`"),
                    format!("pindahkan pengisiannya ke atas, atau beri anotasi: `{name}: int = ...`"),
                ),
            );
            return TExpr::error(span);
        }
        let place = TExpr::new(TK::Global(g), ty, span);
        if wide { place } else { self.narrowed(place) }
    }

    fn name_expr(&mut self, e: &'a Expr, n: &Name, want: Option<Ty>, wide: bool) -> TExpr {
        if &**n == "self" && self.cxr().init.is_some() && matches!(self.resolve(n), Res::Var(_)) {
            return self.init_self(e.span);
        }
        match self.resolve(n) {
            Res::Var(v) => match self.local_fn_value(e, v, want).or_else(|| self.version_value(e, v, want)) {
                Some(f) => f,
                None => self.read_var(v, e.span, wide),
            },
            Res::Later(at) => self.unassigned(n, e.span, Some(at), None, false),
            Res::Fn(f) => self.fn_value(e, &[f], want),
            Res::Entry(en) => {
                if let Some(g) = en.var {
                    return self.read_global(g, e.span, wide);
                }
                self.entry_value(e, &en, want)
            }
            Res::None if &**n == "__name__" => {
                let m = self.cxr().env.module;
                let name = if m == self.loaded.main && !self.loaded.tested { "__main__" } else { &self.loaded.mods[m.0 as usize].name };
                str_lit(name, e.span)
            }
            // The text at the top of the file.
            Res::None if &**n == "__doc__" => {
                let body = &self.loaded.mods[self.cxr().env.module.0 as usize].ast.body;
                match body.iter().min_by_key(|s| s.span.lo).map(|s| &s.kind) {
                    Some(ast::StmtKind::Expr(Expr { kind: ExprKind::Str(text), .. })) => str_lit(text, e.span),
                    _ => TExpr::new(TK::None, self.t.optional(STR), e.span),
                }
            }
            Res::None => match self.variant_by_name(n, want, e.span) {
                Some((ty, v)) => self.variant_value(e, ty, v, want),
                None => self.unknown_name(n, e.span, false),
            },
        }
    }

    /// `self.name` is a method in the `__init__` of a class.
    pub(super) fn is_own_method(&mut self, name: &str) -> bool {
        let Some(c) = self.cxr().init.as_ref().filter(|i| i.struct_fields.is_none()).map(|i| i.class) else { return false };
        let c = self.visible(c);
        self.find_method(c, name, None).is_some_and(|f| !self.d.func(f.0).is_static)
    }

    pub(super) fn this_in_init(&mut self, span: Span) -> TExpr {
        let class = self.cxr().init.as_ref().map_or(ERROR, |i| i.class);
        let class = self.visible(class);
        match self.resolve("self") {
            Res::Var(v) => TExpr::new(TK::Var(v), class, span),
            _ => TExpr::error(span),
        }
    }

    /// `self` as a whole inside `__init__`.
    fn init_self(&mut self, span: Span) -> TExpr {
        self.self_escapes(span);
        match self.struct_self(span) {
            Some(x) => x,
            None => self.this_in_init(span),
        }
    }

    /// A function, type or constructor used as a value.
    fn entry_value(&mut self, e: &'a Expr, en: &Entry, want: Option<Ty>) -> TExpr {
        if !en.funcs.is_empty() {
            return self.fn_value(e, &en.funcs, want);
        }
        if let Some(d) = en.ty.filter(|d| self.lists_values(*d)) {
            if want.is_none_or(|w| self.expected(w, |k| matches!(k, TyK::Func(..)).then_some(())).is_none()) {
                // `for c in Color`, `len(Color)`
                return self.enum_values(d, e.span);
            }
        }
        if en.ty.is_some() || en.builtin.is_some() || en.ext.is_some() || en.alias.is_some() {
            return self.lambda(LamSrc::Name(e), want, e.span);
        }
        if en.module.is_some() {
            self.err(e.span, "a module is not a value", "modul bukan sebuah nilai");
        } else if let (Some(_), ExprKind::Name(name)) = (&en.package, &e.kind) {
            // `import a.b` alone.
            self.diags.push(
                Diag::error(e.span, format!("the module `{name}` itself is not imported"), format!("modul `{name}` sendiri tidak diimpor"))
                    .help(format!("write `import {name}` as well"), format!("tulis `impor {name}` juga")),
            );
        } else {
            self.err(e.span, "a type is not a value here", "tipe bukan sebuah nilai di sini");
        }
        TExpr::error(e.span)
    }

    /// The name of an enum without fields stands for its values.
    fn lists_values(&self, d: DeclId) -> bool {
        let t = self.d.ty(d);
        (t.kind == TypeKind::Enum && t.variants.iter().all(|v| v.fields.is_empty())) || t.methods.contains_key("__values__")
    }

    fn fn_value(&mut self, e: &'a Expr, fs: &[FnId], want: Option<Ty>) -> TExpr {
        let arity = want.and_then(|w| self.expected(w, |k| if let TyK::Func(ps, _) = k { Some(ps.len()) } else { None }));
        let f = self.pick(fs, arity.or_else(|| self.known_arity(e.span)));
        let decl = self.d.func(f);
        let fixed = decl.arity().0 == decl.arity().1 && fs.len() == 1;
        let exact = |ps: &[ast::Param]| ps.iter().all(|p| !p.star) && arity.is_none_or(|n| n == ps.len());
        if self.is_annotated(f) && exact(&decl.def.params) {
            let (module, def) = (decl.module, decl.def);
            let env = decl.nested.as_ref().map(|n| n.generics.clone()).unwrap_or_default();
            let params: Vec<Ty> =
                def.params.iter().filter_map(|p| p.ty.as_ref()).map(|t| self.lower_type_in(t, module, &env)).collect();
            if arity.is_none() && !fixed {
                // Default values may fill the rest.
                let declared = if fs.len() == 1 { params.into_iter().map(Some).collect() } else { vec![] };
                return self.lambda_of(LamSrc::Name(e), want, declared, e.span);
            }
            let i = self.instantiate(f, None, vec![], params.clone(), e.span);
            let ret = self.insts[i.ix()].ret;
            let ty = self.t.func(params, ret);
            return TExpr::new(TK::Func(i), ty, e.span);
        }
        self.lambda(LamSrc::Name(e), want, e.span)
    }

    /// Modules, types and functions named by an expression, unless a variable hides the name.
    pub fn static_entry(&self, e: &Expr) -> Option<Entry> {
        match &e.kind {
            ExprKind::Name(n) => match self.resolve(n) {
                Res::Entry(en) if en.var.is_none() || en.module.is_some() || en.ty.is_some() => Some(Entry { var: None, ..en }),
                _ => None,
            },
            ExprKind::Attr { obj, name, optional: false } => {
                self.static_entry(obj)?.member(&self.d, &name.name)
            }
            _ => None,
        }
    }

    // --------------------------------------------------------- narrowing

    /// The narrowable path an expression reads, if it is one.
    pub fn path_of(&self, e: &TExpr) -> Option<Path> {
        self.path_at(e, false)
    }

    pub(super) fn path_at(&self, e: &TExpr, calls: bool) -> Option<Path> {
        match &e.kind {
            TK::Call(i, args) | TK::CallMethod(i, args) if calls => {
                let n = self.property(*i, args)?;
                let mut p = self.path_at(&args[0], calls)?;
                p.fields.push(n);
                Some(p)
            }
            TK::Var(v) => Some(Path { root: Root::Var(*v), fields: vec![] }),
            TK::Global(g) => Some(Path { root: Root::Glob(*g), fields: vec![] }),
            TK::Block(..) if behind_test(e).is_some() => self.path_at(behind_test(e)?, calls),
            TK::Field(o, i) => {
                let mut p = self.path_at(o, calls)?;
                p.fields.push(if self.is_fixed(o.ty, *i) { FIXED + *i } else { *i });
                Some(p)
            }
            TK::TupleField(o, i) => {
                let mut p = self.path_at(o, calls)?;
                p.fields.push(PART + *i);
                Some(p)
            }
            TK::Index(o, i, _) | TK::DictIndex(o, i) => {
                let mut p = self.path_at(o, calls)?;
                let mut item = Item { text: String::new(), uses: vec![] };
                if !index_text(i, &mut item) {
                    return None;
                }
                let mut items = self.items.borrow_mut();
                let n = items.iter().position(|x| x.text == item.text).unwrap_or_else(|| {
                    items.push(item);
                    items.len() - 1
                });
                p.fields.push(ITEM + n as u32);
                Some(p)
            }
            TK::Unwrap(a, _) | TK::Upcast(a) | TK::Downcast(a) | TK::DowncastChecked(a) | TK::WeakRead(a) => self.path_at(a, calls),
            // Tested for none first.
            TK::Block(_, x) if matches!(x.kind, TK::Unwrap(..)) => self.path_at(x, calls),
            _ => None,
        }
    }

    /// The field has the value that `__init__` gave it as long as the object exists.
    fn is_fixed(&self, of: Ty, field: u32) -> bool {
        let TyK::Nom(d, _) = self.t.kind_ref(of) else { return false };
        let Some((name, ty)) = self.noms[d.0 as usize].first().and_then(|n| n.fields.get(field as usize)) else { return false };
        // A weak reference ends by itself.
        !matches!(self.t.kind_ref(*ty), TyK::Weak(_))
            && self.cxr().init.is_none()
            && !self.changed_fields.contains(name)
            && !self.changed_fields.contains("__init__")
    }

    /// The path whose value a test looks at; `(m := find(x)) is none` tells something about `m`.
    pub(super) fn test_path(&self, e: &TExpr) -> Option<Path> {
        match &e.kind {
            TK::Block(_, v) => self.test_path(v),
            _ => self.read_path(e),
        }
    }

    /// Code that runs without a call in the program can change the place: `__del__` of an object that
    /// goes away, `__str__` in a text, `__eq__` of a key. What a test found out about it is then tested
    /// again where the program relies on it.
    fn shared(&self, e: &TExpr) -> bool {
        match &e.kind {
            TK::Var(v) => {
                let info = &self.cxr().vars[v.ix()];
                self.written_in_closures(info.owner, &info.name)
            }
            TK::Global(g) => {
                let g = &self.d.globals[g.ix()];
                g.assigned_in_funcs || self.cxr().writes().in_closures.contains(&g.name)
            }
            TK::Unwrap(a, _) | TK::Upcast(a) | TK::Downcast(a) | TK::DowncastChecked(a) => self.shared(a),
            // Also a field of a struct: `self` can be the place that holds it, and the names assigned in
            // functions do not include `v.field = x` and `v.method()`.
            _ => true,
        }
    }

    /// A function inside the one that owns the variable assigns it.
    fn written_in_closures(&self, owner: Option<LamId>, name: &Name) -> bool {
        let nested = owner.and_then(|l| self.lambdas[l.ix()].writes.as_ref());
        nested.unwrap_or_else(|| self.cxr().writes()).in_closures.contains(name)
    }

    pub fn set_narrow(&mut self, p: Path, ty: Ty) {
        let f = self.flow();
        f.narrow.retain(|n| n.0 != p);
        f.doubts.retain(|n| n.0 != p);
        f.narrow.push((p, ty));
    }

    /// Forgets what was known about a place and everything reached through it.
    pub fn forget(&mut self, p: &Path) {
        let stays = |n: &(Path, Ty)| !(n.0.root == p.root && n.0.fields.starts_with(&p.fields));
        self.flow().narrow.retain(stays);
        self.flow().doubts.retain(stays);
        if p.fields.is_empty() {
            self.forget_items(Some(p.root));
        }
    }

    /// Forgets what was known about elements whose index uses the variable; about all, it is in doubt.
    pub fn forget_items(&mut self, var: Option<Root>) {
        let Some(v) = var else { return self.doubt_unless(|_, p| !p.has_item()) };
        let flow = &self.cxr().flow;
        if !flow.narrow.iter().chain(&flow.doubts).any(|n| n.0.has_item()) {
            return;
        }
        let (mut narrow, mut doubts) = (std::mem::take(&mut self.flow().narrow), std::mem::take(&mut self.flow().doubts));
        for list in [&mut narrow, &mut doubts] {
            let items = self.items.borrow();
            list.retain(|n| !n.0.fields.iter().any(|f| *f >= ITEM && items[(*f - ITEM) as usize].uses.contains(&v)));
        }
        self.flow().narrow = narrow;
        self.flow().doubts = doubts;
    }

    /// A call may change every field, and the variables that closures assign.
    pub fn after_call(&mut self) {
        if self.cxr().flow.narrow.is_empty() {
            return;
        }
        let writes = self.cxr().writes().clone();
        self.doubt_unless(|s, p| {
            p.is_own()
                && match p.root {
                    // Only functions inside the one that owns the variable can change it.
                    Root::Var(v) => {
                        let info = &s.cxr().vars[v.ix()];
                        !s.written_in_closures(info.owner, &info.name)
                    }
                    Root::Glob(g) => !s.d.globals[g.ix()].assigned_in_funcs && !writes.in_closures.contains(&s.d.globals[g.ix()].name),
                }
        });
    }

    /// It makes no difference how many objects there are with such a value.
    pub(super) fn never_changes(&mut self, ty: Ty) -> bool {
        match self.kind(ty) {
            TyK::Int(_) | TyK::Float(_) | TyK::Bool | TyK::Str => true,
            TyK::Optional(t) => self.never_changes(t),
            TyK::Tuple(ts) => ts.iter().all(|t| self.never_changes(*t)),
            TyK::Nom(d, _) if self.d.ty(d).kind == TypeKind::Enum => self.d.ty(d).variants.iter().all(|v| v.fields.is_empty()),
            TyK::Nom(d, _) => match self.long_tuple(ty) {
                Some(t) => self.never_changes(t),
                None => self.d.ty(d).frozen && self.fields(ty).into_iter().all(|f| self.never_changes(f.1)),
            },
            _ => false,
        }
    }

    /// Applies the narrowed type of a place that is read.
    pub fn narrowed(&mut self, place: TExpr) -> TExpr {
        if self.cxr().flow.narrow.is_empty() {
            return place;
        }
        let Some(p) = self.path_of(&place) else { return place };
        let Some(ty) = self.cxr().flow.narrow.iter().find(|n| n.0 == p).map(|n| n.1) else { return place };
        self.narrow_to(place, ty)
    }

    /// Reads `place`, known to hold a `ty`.
    pub fn narrow_to(&mut self, place: TExpr, ty: Ty) -> TExpr {
        let span = place.span;
        // The library may have moved the elements of a list, so the program looks again.
        let checked = matches!(place.kind, TK::Index(..) | TK::DictIndex(..)) || self.path_of(&place).is_some_and(|p| p.has_item());
        let mut x = self.rvalue(place);
        if self.outcome(x.ty).is_some_and(|_| self.outcome(ty).is_none()) {
            x = self.part_of_outcome(x, ty);
        }
        let shared = self.shared(&x);
        if let &TyK::Optional(t) = self.t.kind_ref(x.ty) {
            if !matches!(self.t.kind_ref(ty), TyK::Optional(_)) {
                x = unwrap(x, t, checked || shared);
            }
        }
        if self.is_json(x.ty) && !self.is_json(ty) {
            let shown = self.show(ty);
            return self.thing_as(x.clone(), ty, super::things::Unfit::Type(&shown)).unwrap_or(x);
        }
        if self.is_class(ty) && self.t.zonk(x.ty) != self.t.zonk(ty) {
            let x = x.boxed();
            return TExpr::new(if shared { TK::DowncastChecked(x) } else { TK::Downcast(x) }, ty, span);
        }
        x
    }

    // --------------------------------------------------------- attributes

    fn attr_expr(&mut self, e: &'a Expr, obj: &'a Expr, name: &'a ast::Ident, optional: bool, want: Option<Ty>, wide: bool) -> TExpr {
        let span = e.span;
        let obj = super::calls::without_object(obj).unwrap_or(obj);
        if !optional {
            if let Some(x) = self.super_attr(obj, name, span) {
                return x;
            }
            if matches!(&*name.name, "__name__" | "__qualname__") {
                if let Some(x) = self.type_name(obj, &*name.name == "__qualname__", span) {
                    return x;
                }
            }
            if &*name.name == "__doc__" {
                if let Some(doc) = self.doc_of(obj) {
                    return doc.map_or(TExpr::new(TK::None, NONE_T, span), |d| str_lit(d, span));
                }
            }
            if let Some((x, _)) = crate::class_vars::of_type(e).filter(|_| !self.cxr().env.is_std && self.type_of(obj).is_some()) {
                if let Some(v) = self.attr_of_type(x, name, span) {
                    return v;
                }
            }
            if let Some(x) = self.type_of(e) {
                let x = self.value(x, None);
                let x = self.require_value(x);
                return self.type_text(x, span);
            }
            if let Some(t) = self.basic_type(obj) {
                if self.find_method(t, &name.name, None).is_some() {
                    return self.lambda(LamSrc::Name(e), want, span);
                }
            }
            if let Some(en) = self.static_entry(obj) {
                if let Some(m) = en.module {
                    return self.module_member(e, m, name, want, wide);
                }
                if let Some(d) = en.ty {
                    // `Order.Line` with a class in the body of `Order`
                    return match en.member(&self.d, &name.name) {
                        Some(inner) => self.entry_value(e, &inner, want),
                        None => self.type_member(e, d, name, want),
                    };
                }
            }
            if let Some(inner) = self.inner_of_self(obj, name) {
                return self.entry_value(e, &inner, want);
            }
            if let Some(x) = self.init_field(obj, name, span) {
                return x;
            }
            // A property
            if matches!(&obj.kind, ExprKind::Name(n) if &**n == "self") && self.is_own_method(&name.name) {
                let me = self.this_in_init(obj.span);
                if self.getter(me.ty, &name.name).is_some() {
                    let gives = self.self_call(None, &name.name, obj.span);
                    let r = self.field_of(me, name, span, want);
                    self.flow().fields.extend(gives);
                    return r;
                }
            }
        }
        let o = self.value(obj, None);
        if optional {
            return self.optional_chain(o, span, |s, o| {
                let place = s.field_of(o, name, span, want);
                let place = s.late_read(place);
                s.rvalue(place)
            });
        }
        let place = self.field_of(o, name, span, want);
        let place = if wide { place } else { self.narrowed(place) };
        self.late_read(place)
    }

    /// `self.Line` where the base class `Order` of another module has the class `Line` in its body. Those of the same
    /// module are known already, see `inner_classes.rs`.
    pub(super) fn inner_of_self(&mut self, obj: &Expr, name: &ast::Ident) -> Option<Entry> {
        if !matches!(&obj.kind, ExprKind::Name(n) if &**n == "self") {
            return None;
        }
        let &TyK::Nom(d, _) = self.t.kind_ref(self.cxr().env.self_ty?) else { return None };
        let inner = self.d.inner_class(d, &name.name).filter(|_| !self.d.has_member(d, &name.name))?;
        if let Some(other) = self.d.replaces_inner(d, &name.name) {
            let (class, other) = (self.d.ty(d).name.clone(), self.d.ty(other).name.clone());
            self.diag(crate::inner_classes::unclear(name, &class, &other));
        }
        Some(inner)
    }

    fn module_member(&mut self, e: &'a Expr, m: ModId, name: &ast::Ident, want: Option<Ty>, wide: bool) -> TExpr {
        match self.d.scopes[m.0 as usize].get(&name.name).cloned() {
            Some(en) => match en.var {
                Some(g) => self.read_global(g, e.span, wide),
                None => self.entry_value(e, &en, want),
            },
            None => self.no_member(m, name),
        }
    }

    pub fn no_member(&mut self, m: ModId, name: &ast::Ident) -> TExpr {
        let module = self.loaded.mods[m.0 as usize].name.clone();
        let mut d = Diag::error(
            name.span,
            format!("module `{module}` has no `{}`", name.name),
            format!("modul `{module}` tidak punya `{}`", name.name),
        );
        if let Some((en, id)) = crate::decls::instead(&module, &name.name) {
            d = d.help(en, id);
        } else if let Some(b) = scan::best_match(&name.name, self.d.scopes[m.0 as usize].keys().map(|k| &**k)) {
            d = d.help(format!("did you mean `{b}`?"), format!("maksud Anda `{b}`?"));
        }
        self.diag(d);
        TExpr::error(name.span)
    }

    /// `Type.CONST`, `Enum.Variant`, `Type.static_method` as values.
    fn type_member(&mut self, e: &'a Expr, d: DeclId, name: &ast::Ident, want: Option<Ty>) -> TExpr {
        let mut at = Some(d);
        while let Some(c) = at {
            if let Some((_, g)) = self.d.ty(c).consts.iter().find(|c| c.0 == name.name) {
                let g = *g;
                return self.read_global(g, e.span, false);
            }
            at = self.d.ty(c).base_decl;
        }
        if let Some(v) = self.d.ty(d).variants.iter().position(|v| v.is_named(&name.name)) {
            let ty = self.open_type(d, want, e.span);
            return self.variant_value(e, ty, v, want);
        }
        if matches!(&*name.name, "__mro__" | "__bases__") && self.d.ty(d).kind == TypeKind::Class {
            let line = self.class_line(d, &*name.name == "__bases__", e.span);
            return self.prelude_call("tuple", vec![line], e.span);
        }
        if &*name.name == "__members__" {
            let ty = self.open_type(d, None, e.span);
            if let Ok(x) = self.enum_lookup(ty, "__members__", vec![], e.span) {
                return x;
            }
        }
        // `Dog.sound` where every dog has its own `sound`: the value a new dog gets.
        if self.d.has_field(d, &name.name) {
            let ty = self.open_type(d, None, e.span);
            if let Some(v) = self.field(ty, &name.name).and_then(|(i, _)| self.value_for_all(ty, i)) {
                return TExpr { span: e.span, ..v };
            }
        }
        if let Some((_, fs)) = self.d.find_method(d, &name.name) {
            if !self.d.func(fs[0]).marks.getter && &*name.name != "__init__" {
                return self.lambda(LamSrc::Name(e), want, e.span);
            }
            if let Some(s) = self.source(d, &name.name) {
                let ty = self.open_type(d, None, e.span);
                if let Some(x) = self.source_value(ty, s, e.span) {
                    return x;
                }
            }
            let n = &self.d.ty(d).name;
            let diag = Diag::error(
                name.span,
                format!("`{}` needs an object of type `{n}`", name.name),
                format!("`{}` memerlukan objek bertipe `{n}`", name.name),
            )
            .help(format!("for example `x => x.{}`", name.name), format!("misalnya `x => x.{}`", name.name));
            self.diag(diag);
            return TExpr::error(e.span);
        }
        let type_name = self.d.ty(d).name.clone();
        let mut line = std::iter::successors(Some(d), |d| self.d.ty(*d).base_decl).map(|d| self.d.ty(d));
        if let Some(f) = line.find_map(|t| t.fields.iter().chain(&t.defaults).find(|f| f.name == name.name)) {
            let (at, n) = (f.span, &name.name);
            self.diag(
                Diag::error(
                    name.span,
                    format!("`{n}` is a field: every `{type_name}` object has its own, `{type_name}` itself has none"),
                    format!("`{n}` adalah atribut: tiap objek `{type_name}` punya sendiri, `{type_name}` tidak punya"),
                )
                .note(at, "the field", "atributnya")
                .help(
                    format!("read it from an object (`x.{n}`); for one value shared by all, write `const {n} = ...` in the class or use a global variable"),
                    format!("baca dari sebuah objek (`x.{n}`); untuk satu nilai bersama, tulis `const {n} = ...` di kelas atau pakai variabel global"),
                ),
            );
            return TExpr::error(e.span);
        }
        let mut options: Vec<Name> = self.d.ty(d).variants.iter().map(|v| v.name.name.clone()).collect();
        options.extend(self.d.ty(d).consts.iter().map(|c| c.0.clone()));
        options.extend(self.d.ty(d).methods.keys().cloned());
        let mut diag = Diag::error(
            name.span,
            format!("`{type_name}` has no `{}`", name.name),
            format!("`{type_name}` tidak punya `{}`", name.name),
        );
        if let Some(b) = scan::best_match(&name.name, options.iter().map(|n| &**n)) {
            diag = diag.help(format!("did you mean `{b}`?"), format!("maksud Anda `{b}`?"));
        }
        self.diag(diag);
        TExpr::error(e.span)
    }

    /// The type `d` with unknown type arguments, taken from the expected type if that fits.
    pub fn open_type(&mut self, d: DeclId, want: Option<Ty>, at: Span) -> Ty {
        let n = self.d.ty(d).generics.len();
        if n > 0 {
            if let Some(w) = want {
                let same = self.expected(w, |k| if let TyK::Nom(x, args) = k { (x == d).then_some(args) } else { None });
                if let Some(args) = same {
                    return self.t.mk(TyK::Nom(d, args));
                }
            }
        }
        let args: Vec<Ty> = (0..n).map(|i| self.open(at, 100 + i as u32)).collect();
        self.t.mk(TyK::Nom(d, args.into()))
    }

    /// `self.x` inside `__init__`: fields count as unassigned until they are written.
    fn init_field(&mut self, obj: &Expr, name: &ast::Ident, span: Span) -> Option<TExpr> {
        let class = self.cxr().init.as_ref()?.class;
        if !matches!(&obj.kind, ExprKind::Name(n) if &**n == "self") {
            return None;
        }
        let object = self.visible(class);
        if let Res::Var(me) = self.resolve("self") {
            let me = TExpr::new(TK::Var(me), object, span);
            if let Some(x) = self.variable_of(&me, name, span) {
                return Some(x);
            }
        }
        let (i, ty) = self.field(class, &name.name)?;
        if self.unassigned_fields().contains(&i) {
            if let Some(c) = &mut self.cx().init {
                c.early.push((span, i));
            }
            if self.t.open_var(ty).is_some() {
                self.err(
                    span,
                    format!("field `{}` is read before it has a value", name.name),
                    format!("atribut `{}` dibaca sebelum diberi nilai", name.name),
                );
                return Some(TExpr::error(span));
            }
        }
        let place = self.init_place(i, ty, span)?;
        let place = self.narrowed(place);
        Some(self.late_read(place))
    }

    /// The storage of a field of `self` inside `__init__`.
    pub fn init_place(&mut self, i: u32, ty: Ty, span: Span) -> Option<TExpr> {
        let c = self.cxr().init.as_ref()?;
        if let Some(vars) = &c.struct_fields {
            return Some(TExpr::new(TK::Var(vars[i as usize]), ty, span));
        }
        let class = c.class;
        let class = self.visible(class);
        match self.resolve("self") {
            Res::Var(v) => Some(TExpr::new(TK::Field(TExpr::new(TK::Var(v), class, span).boxed(), i), ty, span)),
            _ => None,
        }
    }

    /// `o?.x`: none when `o` is none.
    pub fn optional_chain(&mut self, o: TExpr, span: Span, f: impl FnOnce(&mut Self, TExpr) -> TExpr) -> TExpr {
        let TyK::Optional(t) = self.kind(o.ty) else {
            if *self.t.kind_ref(o.ty) == TyK::NoneT {
                self.err(span, "this is always none", "ini selalu kosong");
                return TExpr::error(span);
            }
            return f(self, o);
        };
        let (let_, r) = self.temp("o", o);
        let before = self.cxr().flow.clone();
        let x = f(self, unwrap(r.clone(), t, false));
        let after = std::mem::take(self.flow());
        self.cx().flow = after.join(before);
        if self.t.has_error(x.ty) {
            return TExpr::error(span);
        }
        if *self.t.kind_ref(x.ty) == TyK::Unit {
            let call = TStmt { kind: TS::Expr(x), span };
            let test = TStmt { kind: TS::If(is_none(r), vec![], vec![call]), span };
            let nothing = TExpr::new(TK::Print(vec![], false), UNIT, span);
            return TExpr::new(TK::Block(vec![let_, test], nothing.boxed()), UNIT, span);
        }
        let ty = self.t.optional(x.ty);
        let x = self.coerce(x, ty, &Why::Value);
        let none = TExpr::new(TK::None, ty, span);
        block(vec![let_], TExpr::new(TK::Cond(is_none(r).boxed(), none.boxed(), x.boxed()), ty, span))
    }

    /// `self.head.next` as it is written, for messages.
    pub(super) fn place_text(&mut self, e: &TExpr) -> Option<String> {
        match &e.kind {
            TK::Var(v) => {
                let v = &self.cxr().vars[v.ix()];
                (v.kind != VarKind::Temp).then(|| v.name.to_string()).filter(|n| !n.starts_with("__"))
            }
            TK::Block(_, x) if matches!(x.kind, TK::Unwrap(..)) => self.place_text(x),
            TK::Global(g) => Some(self.d.globals[g.ix()].name.to_string()).filter(|n| !n.starts_with("__")),
            TK::Field(o, i) => {
                let inner = self.place_text(o)?;
                let name = self.fields(o.ty).get(*i as usize)?.0.clone();
                Some(format!("{inner}.{name}"))
            }
            TK::Unwrap(e, _) | TK::Upcast(e) | TK::Downcast(e) | TK::DowncastChecked(e) => self.place_text(e),
            _ => None,
        }
    }

    /// The place `o.name`.
    pub fn field_of(&mut self, o: TExpr, name: &ast::Ident, span: Span, want: Option<Ty>) -> TExpr {
        let o = self.needed_object(o, Use::Attr(name.name.clone()));
        if self.is_mistake(&o) {
            return o;
        }
        let o = self.settled(o);
        let ty = self.concrete(o.ty);
        match self.t.get(ty) {
            TyK::Error | TyK::Never => return TExpr::error(span),
            TyK::Var(_) => {
                self.unknown_type(&o);
                return TExpr::error(span);
            }
            TyK::Nom(d, _) if &*name.name == "value" && self.d.stop_classes.is_some_and(|c| c[0] == d) => return self.stop_value(o, span),
            TyK::Nom(d, _) => {
                if let Some(x) = self.error_part(&o, ty, &name.name) {
                    return x;
                }
                if let Some((i, mut fty)) = self.field(ty, &name.name) {
                    if self.t.open_var(fty).is_some() && (self.infer_fields(ty, span) || self.infer_field(ty, &name.name, span)) {
                        if let Some((_, t)) = self.field(ty, &name.name) {
                            fty = t;
                        }
                    }
                    if self.t.open_var(fty).is_some() {
                        if self.put_off(fty, span) {
                            return TExpr::error(span);
                        }
                        if let Some(d) = self.no_init(ty, &name.name) {
                            self.diag(d);
                            return TExpr::error(span);
                        }
                        let (at, own) = match self.field_decl(ty, i) {
                            Some((c, k)) => match self.t.get(c) {
                                TyK::Nom(d, _) => (self.d.ty(d).fields[k].span, self.show(c)),
                                _ => (span, String::new()),
                            },
                            None => (span, String::new()),
                        };
                        self.diag(
                            Diag::error(
                                span,
                                format!("the type of field `{}` of `{own}` is not known yet", name.name),
                                format!("tipe atribut `{}` milik `{own}` belum diketahui", name.name),
                            )
                            .note(at, "the field", "atributnya")
                            .help(
                                format!("annotate it in the class: `{}: int`", name.name),
                                format!("beri anotasi di kelasnya: `{}: int`", name.name),
                            ),
                        );
                        return TExpr::error(span);
                    }
                    return TExpr::new(TK::Field(o.boxed(), i), fty, span);
                }
                if let Some(x) = self.variable_of(&o, name, span) {
                    return x;
                }
                if self.is_json(ty) {
                    if let Some(x) = self.thing_field(&o, name, span, want) {
                        return x;
                    }
                    if matches!(&*name.name, "__name__" | "__qualname__") && !self.strict {
                        return self.method_call_typed(o, "__fn_name", vec![], span);
                    }
                }
                if self.d.ty(d).kind == TypeKind::Enum && &*name.name == "name" {
                    return self.variant_name(o, d, span);
                }
                if let Some((f, owner)) = self.getter(ty, &name.name) {
                    return self.call_fn(f, Some(owner), Some(o), &[], vec![], None, span);
                }
            }
            TyK::Optional(_) => {
                let shown = self.show(ty);
                let place = self.place_text(&o);
                self.diag(
                    Diag::error(
                        name.span,
                        format!("this value may be none (`{shown}`), so `.{}` is not possible", name.name),
                        format!("nilai ini mungkin kosong (`{shown}`), jadi `.{}` tidak bisa dipakai", name.name),
                    )
                    .help(
                        match &place {
                            Some(o) => format!(
                                "test it first with `if {o} is not None:`, or write `{o}?.{n}` to get none then, or `{o}!.{n}` if it cannot be none here",
                                n = name.name
                            ),
                            None => format!("store it in a variable and test it with `is not none` first, or write `?.{}`", name.name),
                        },
                        match &place {
                            Some(o) => format!(
                                "periksa dulu dengan `jika {o} bukan kosong:`, atau tulis `{o}?.{n}` agar hasilnya kosong, atau `{o}!.{n}` jika di sini tidak mungkin kosong",
                                n = name.name
                            ),
                            None => format!("simpan di variabel lalu periksa dengan `is not none`, atau tulis `?.{}`", name.name),
                        },
                    ),
                );
                return TExpr::error(span);
            }
            // `n.real`; also a property of `extend str:`.
            _ => {
                if let Some((f, owner)) = self.getter(ty, &name.name) {
                    return self.call_fn(f, Some(owner), Some(o), &[], vec![], None, span);
                }
            }
        }
        // `for kind, n in counts.items(): print(kind.__name__, n)` with `counts[type(x)] += 1`: a class is its name there.
        if matches!(self.t.kind_ref(ty), TyK::Str) && matches!(&*name.name, "__name__" | "__qualname__") && !self.strict && !self.cxr().env.is_std {
            return if &*name.name == "__name__" { self.prelude_call("__last_name", vec![o], span) } else { o };
        }
        if let TyK::Func(..) = self.t.get(ty) {
            match &*name.name {
                "__name__" => return self.prelude_call("__fn_short_name", vec![o], span),
                "__qualname__" => return self.prelude_call("__fn_long_name", vec![o], span),
                "__doc__" => {
                    self.diag(
                        Diag::error(
                            name.span,
                            "a function value has no `__doc__`: it may be a lambda",
                            "nilai fungsi tidak punya `__doc__`: bisa jadi berupa lambda",
                        )
                        .help("pass the text as another argument of type `str`", "berikan teksnya sebagai argumen lain bertipe `str`"),
                    );
                    return TExpr::error(span);
                }
                _ => {
                    if let Some(x) = self.class_value_attr(&o, name, span, want) {
                        return x;
                    }
                }
            }
        }
        // A method used as a value: `f = obj.method`.
        if self.find_method(ty, &name.name, None).is_some() {
            return self.method_value(o, name, span, want);
        }
        if let Some((f, owner)) = self.implied_method(ty, &format!("{}{}", crate::implied::GET, name.name)) {
            return self.call_fn(f, Some(owner), Some(o), &[], vec![], None, span);
        }
        // Another method may fit once the elements are known.
        if self.put_off(ty, name.span) {
            return TExpr::error(span);
        }
        if let Some((f, owner)) = self.find_method(ty, &hook(GET, &name.name), Some(0)) {
            let r = self.call_fn(f, Some(owner), Some(o), &[], vec![], None, span);
            // It only raises errors for this name.
            return if r.ty == NEVER { self.never_as(r, STR) } else { r };
        }
        if self.cxr().env.is_std && &*name.name == "__await__" {
            return self.not_awaitable(ty, name.span);
        }
        let shown = self.show(ty);
        let mut d = Diag::error(
            name.span,
            format!("`{shown}` has no field or method `{}`", name.name),
            format!("`{shown}` tidak punya atribut atau metode `{}`", name.name),
        );
        if let Some(d) = self.misspelt_init(ty).filter(|_| self.changed_fields.contains(&name.name)) {
            self.diag(d);
            return TExpr::error(span);
        }
        let mut names: Vec<Name> = self.fields(ty).into_iter().map(|f| f.0).collect();
        names.extend(self.method_names(ty));
        if let ("Struct", "unpack" | "unpack_from" | "iter_unpack" | "pack_into") = (&*shown, &*name.name) {
            let (en, id) = crate::formats::STRUCT_HELP;
            d = d.help(en, id);
        } else if let Some(b) = scan::best_match(&name.name, names.iter().map(|n| &**n)) {
            d = d.help(format!("did you mean `{b}`?"), format!("maksud Anda `{b}`?"));
        } else if let &TyK::Nom(c, _) = self.t.kind_ref(ty) {
            if self.find_method(ty, "__await_any", Some(0)).is_some() {
                d = self.about_lost(d);
            } else if let Some(k) = self.d.subclass_with(c, |t| t.methods.contains_key(&name.name) || t.fields.iter().any(|f| f.name == name.name)) {
                let k = self.d.ty(k).name.clone();
                d = d.help(
                    format!("`{k}` has it, but not every subclass: test with `isinstance(x, {k})` first, or define it in `{shown}`"),
                    format!("`{k}` punya, tetapi tidak semua turunannya: periksa dulu dengan `isinstance(x, {k})`, atau definisikan di `{shown}`"),
                );
            } else if self.changed_fields.contains(&name.name) && !self.loaded.mods[self.d.ty(c).module.0 as usize].is_std {
                let n = &name.name;
                d = if self.find_method(ty, "__init__", None).is_some() {
                    d.help(
                        format!("every field gets its first value in `__init__`: write `self.{n} = 0` there, or `self.{n}: int? = None` if it has none yet"),
                        format!("setiap atribut mendapat nilai pertamanya di `__init__`: tulis `diri.{n} = 0` di sana, atau `diri.{n}: int? = kosong` jika belum ada"),
                    )
                } else {
                    d.help(
                        format!("declare every field in the class: write `{n}: str = \"\"` below `class {shown}:`"),
                        format!("deklarasikan setiap atribut di kelasnya: tulis `{n}: str = \"\"` di bawah `kelas {shown}:`"),
                    )
                };
            }
        }
        if matches!((self.t.get(ty), &*name.name), (TyK::Func(..), "cache_clear" | "cache_info" | "cache_parameters" | "__wrapped__")) {
            d = d.help(
                format!("only the name of a function with `@cache` or `@lru_cache` has it: `fib.{}(...)`, not another variable with the function", name.name),
                format!("hanya nama fungsi dengan `@cache` atau `@lru_cache` yang memilikinya: `fib.{}(...)`, bukan variabel lain berisi fungsi itu", name.name),
            );
        } else if let TyK::Func(..) = self.t.get(ty) {
            d = d.help(
                "a function value has no attributes: use a class with the attribute and a method `__call__`, or keep the value in a variable",
                "nilai fungsi tidak punya atribut: pakai kelas dengan atribut itu dan metode `__call__`, atau simpan nilainya di variabel",
            );
        }
        let d = self.convert_help(d, ty);
        let d = self.about_generator(d, ty);
        let text = format!("'{}' object has no attribute '{}'", self.python_name(ty), name.name);
        self.mistake_with(vec![o], Raised::Attribute, text, d, span)
    }

    /// The method behind a `@property`.
    pub fn getter(&mut self, ty: Ty, name: &str) -> Option<(FnId, Ty)> {
        self.find_method(ty, name, Some(0)).filter(|f| self.d.func(f.0).marks.getter)
    }

    /// Reports a value whose type nothing has fixed so far.
    pub fn unknown_type(&mut self, x: &TExpr) {
        if self.cxr().skipping || self.put_off(x.ty, x.span) {
            return;
        }
        if let TK::Call(i, _) | TK::CallMethod(i, _) = &x.kind {
            let inst = &self.insts[i.ix()];
            if let (InstState::Checking, InstKind::Fn(f)) = (inst.state, &inst.kind) {
                let name = self.d.func(*f).def.name.clone();
                self.diag(
                    Diag::error(
                        x.span,
                        format!("the return type of the recursive function `{}` is not known yet", name.name),
                        format!("tipe hasil fungsi rekursif `{}` belum diketahui", name.name),
                    )
                    .note(name.span, "annotate it here: `-> int`", "beri anotasi di sini: `-> int`"),
                );
                return;
            }
        }
        self.diag(
            Diag::error(x.span, "the type of this value is not known yet", "tipe nilai ini belum diketahui")
                .help("add a type annotation where the value is created", "beri anotasi tipe di tempat nilai ini dibuat"),
        );
    }

    /// Names of all methods a type has, for suggestions.
    pub fn method_names(&mut self, ty: Ty) -> Vec<Name> {
        let mut out = vec![];
        let mut at = match self.t.get(ty) {
            TyK::Nom(d, _) => Some(d),
            _ => None,
        };
        while let Some(d) = at {
            out.extend(self.d.ty(d).methods.keys().cloned());
            at = self.d.ty(d).base_decl;
        }
        let names: Vec<Name> = self.d.extend_methods.keys().cloned().collect();
        for n in names {
            if !n.starts_with("__") && self.find_method(ty, &n, None).is_some() {
                out.push(n);
            }
        }
        out
    }

    /// Tries to learn the types of unannotated fields from an annotated `__init__`.
    pub(super) fn infer_fields(&mut self, ty: Ty, at: Span) -> bool {
        let Some((f, owner)) = self.find_method(ty, "__init__", None) else { return false };
        if !self.is_annotated(f) {
            return false;
        }
        let module = self.d.func(f).module;
        let tys: Vec<&ast::TypeExpr> = self.d.func(f).def.params.iter().skip(1).filter_map(|p| p.ty.as_ref()).collect();
        let params: Vec<Ty> =
            tys.into_iter().map(|t| self.lower_type_in(t, module, &[])).collect();
        let i = self.instantiate_method(f, owner, params, at);
        self.insts[i.ix()].state == InstState::Done
    }

    /// `def setup(self): self.more = []` in a subclass, which the `__init__` of the base class calls: checks the methods
    /// that give the field a value and need no arguments.
    fn infer_field(&mut self, ty: Ty, field: &Name, at: Span) -> bool {
        let Some(d) = self.d_of(ty).filter(|d| !self.is_std_mod(self.d.ty(*d).module)) else { return false };
        let names: Vec<Name> = self.d.ty(d).method_list.iter().map(|f| self.d.func(*f).def.name.name.clone()).collect();
        let mut done = false;
        for n in names {
            let Some((f, owner)) = self.find_method(ty, &n, Some(0)) else { continue };
            let def = self.d.func(f).def;
            let mut set = vec![];
            scan::init_fields(&def.body, &mut set);
            if def.params.len() == 1 && &*n != "__init__" && set.iter().any(|s| s.0 == *field) {
                let i = self.instantiate_method(f, owner, vec![], at);
                done |= self.insts[i.ix()].state == InstState::Done;
            }
        }
        done
    }

    fn variant_name(&mut self, o: TExpr, d: DeclId, span: Span) -> TExpr {
        let names: Vec<Name> = self.d.ty(d).variants.iter().map(|v| v.name.name.clone()).collect();
        let (st, r) = self.temp("e", o);
        let tag = TExpr::new(TK::EnumTag(r.boxed()), INT, span);
        let (st2, tag) = self.temp("tag", tag);
        let mut out = str_lit(names.last().map_or("", |n| n), span);
        for (i, n) in names.iter().enumerate().rev().skip(1) {
            let test = binary(BinOp::Eq, tag.clone(), int_lit(i as i128, span));
            out = TExpr::new(TK::Cond(test.boxed(), str_lit(n, span).boxed(), out.boxed()), STR, span);
        }
        block(vec![st, st2], out)
    }

    // ------------------------------------------------- literals of containers

    fn list_literal(&mut self, xs: &'a [Expr], want: Option<Ty>, span: Span) -> TExpr {
        let want = want.and_then(|w| match self.is_json(w) {
            true => Some(w),
            false => self.expected(w, |k| if let TyK::List(t) = k { Some(t) } else { None }),
        });
        if has_star(xs) {
            return self.star_list(xs, want, span);
        }
        let (items, t) = self.elements(xs, want, span);
        let ty = self.t.list(t);
        TExpr::new(TK::ListLit(items), ty, span)
    }

    /// A function of the prelude, not one of the program with the same name.
    fn names_std(&self, e: &Expr) -> bool {
        self.static_entry(e).is_some_and(|en| en.funcs.first().is_some_and(|f| self.d.func(*f).is_std))
    }

    /// `for t in (int, float)`: `t(text)` gives an int or a float, which keep their types. And
    /// `{"max": max, "count": len}`: `max` gives one of its values, whatever they are, and `len` an int.
    fn converters(&mut self, xs: &[&Expr]) -> Option<Ty> {
        let has = |name: &str| xs.iter().any(|x| matches!(&x.kind, ExprKind::Name(n) if &**n == name));
        let basic = |x: &Expr| matches!(&x.kind, ExprKind::Name(n) if matches!(&**n, "int" | "float" | "bool" | "str"));
        let own = |x: &Expr| matches!(&x.kind, ExprKind::Name(n) if matches!(&**n, "max" | "min" | "sum"));
        let one = |x: &Expr| match &x.kind {
            ExprKind::Name(n) => matches!(&**n, "max" | "min" | "sum" | "len"),
            ExprKind::Lambda { params, .. } => params.len() == 1,
            _ => false,
        };
        let all = || xs.iter().copied();
        let types = has("int") && has("float") && all().all(basic);
        let reductions = all().any(own) && !all().all(own) && all().all(one);
        if !(types || reductions) || self.strict || self.cxr().env.is_std {
            return None;
        }
        if !all().all(|x| matches!(x.kind, ExprKind::Lambda { .. }) || if types { self.names_type(x) } else { self.names_std(x) }) {
            return None;
        }
        let json = self.program_json()?;
        let v = self.t.fresh();
        Some(self.t.func(vec![v], json))
    }

    /// Elements of a literal, converted to their common type.
    fn elements(&mut self, xs: &'a [Expr], want: Option<Ty>, span: Span) -> (Vec<TExpr>, Ty) {
        if xs.is_empty() {
            let t = match want {
                Some(w) => w,
                None => self.open(span, 0),
            };
            return (vec![], t);
        }
        let known = want.filter(|w| self.t.open_var(*w).is_none()).or_else(|| self.converters(&xs.iter().collect::<Vec<_>>()));
        let before = self.moment();
        let mut items: Vec<TExpr> = vec![];
        let mut common: Option<Ty> = known;
        for x in xs {
            let v = self.next_part(x, common, known.is_some());
            if known.is_none() {
                common = match common {
                    None => Some(v.ty),
                    Some(c) => match self.join_parts(c, v.ty, v.span) {
                        Some(t) => Some(t),
                        None => {
                            self.no_common_type(c, &v);
                            return (vec![], ERROR);
                        }
                    },
                };
            }
            items.push(v);
        }
        let mut t = common.unwrap_or(ERROR);
        let functions = items.iter().any(|x| matches!(self.t.kind_ref(x.ty), TyK::Func(..)));
        if known.is_none() && self.is_json(t) && (functions || xs.iter().any(is_mixture)) {
            // `[[1, 2.5], "a"]`: everything inside keeps its own type.
            // `t` may be the open type of `sum(row["qty"])`, which is forgotten now.
            self.go_back(&before);
            let json = self.json_type();
            return self.elements(xs, json, span);
        }
        if *self.t.kind_ref(t) == TyK::NoneT {
            let v = self.open(span, 0);
            t = self.t.optional(v);
        } else if known.is_none() && (self.is_class(t) || self.may_mix(t) && !self.open_count(t)) {
            // Objects of other classes, or values of another type, may be added later.
            let v = self.open(span, 0);
            self.gives_any(t, v, true, &Why::Element, span);
            if self.t.open_var(v).is_none() || self.t.unify(v, t) {
                t = v;
            }
        }
        let items = items.into_iter().map(|i| self.coerce(i, t, &Why::Part)).collect();
        (items, t)
    }

    /// `(1, "a")`: every element has a type of its own.
    fn tuple_literal(&mut self, xs: &'a [Expr], want: Option<Ty>, span: Span) -> TExpr {
        let wants: Option<Vec<Ty>> =
            want.and_then(|w| self.expected(w, |k| if let TyK::Tuple(ts) = k { Some(ts.to_vec()) } else { None }));
        let wants = if want.is_none() { self.converters(&xs.iter().collect::<Vec<_>>()).map(|t| vec![t; xs.len()]) } else { wants };
        let items: Vec<TExpr> = xs
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let w = wants.as_ref().and_then(|w| w.get(i).copied());
                // `[(max, (3, 9)), (len, ("abc",))]`
                let w = if w.is_some_and(|w| !self.t.has_vars(w)) { w } else { self.any_kind_of_function(x).or(w) };
                let v = self.value(x, w);
                self.note_part(x, v.ty);
                // `("abc",)` in the second row, where the first one has `(1, 2)`: they are joined later.
                let other = w.and_then(|w| self.long_tuple(w)).filter(|t| !self.is_json(*t)).is_some_and(|t| match self.t.get(v.ty) {
                    TyK::Tuple(ts) => !ts.is_empty() && !self.all_fit(&ts, t),
                    _ => false,
                });
                // `return row["name"], 1` where another `return` gives a `str` here.
                let other = other || !self.strict && w.is_some_and(|w| self.is_inferred(w) && self.became_any(v.ty, w));
                match w {
                    Some(w) if !other && !self.t.has_vars(w) => self.try_coerce(v, w).unwrap_or_else(|e| e),
                    _ => self.none_is_optional(v),
                }
            })
            .collect();
        let ty = self.t.tuple(items.iter().map(|i| i.ty).collect());
        TExpr::new(TK::TupleLit(items), ty, span)
    }

    fn dict_literal(&mut self, kvs: &'a [(Option<Expr>, Expr)], want: Option<Ty>, span: Span) -> TExpr {
        if kvs.is_empty() {
            if let Some(t) = want.and_then(|w| self.expected(w, |k| if let TyK::Set(t) = k { Some(t) } else { None })) {
                let ty = self.t.set(t);
                return TExpr::new(TK::SetLit(vec![]), ty, span);
            }
        }
        let hint = want;
        let texts = || kvs.iter().all(|e| e.0.as_ref().is_some_and(|k| matches!(k.kind, ExprKind::Str(_))));
        let want = want.and_then(|w| match self.is_json(w) {
            true => texts().then_some((STR, w)),
            false => self.expected(w, |k| if let TyK::Dict(a, b) = k { Some((a, b)) } else { None }),
        });
        if kvs.iter().any(|e| e.0.is_none()) {
            return self.star_dict(kvs, want, span);
        }
        let (mut kt, mut vt) = match want {
            Some((k, v)) => (Some(k), Some(v)),
            None if kvs.is_empty() => (Some(self.open(span, 0)), Some(self.open(span, 1))),
            None => (None, None),
        };
        kt = kt.filter(|k| kvs.is_empty() || self.t.open_var(*k).is_none());
        vt = vt.filter(|k| kvs.is_empty() || self.t.open_var(*k).is_none() && !self.is_open_number(*k));
        if !kvs.is_empty() {
            vt = vt.or_else(|| self.record_values(span)).or_else(|| self.converters(&kvs.iter().map(|e| &e.1).collect::<Vec<_>>()));
        }
        let (fixed_k, fixed_v) = (kt.is_some(), vt.is_some());
        let before = self.moment();
        let mut items = vec![];
        for (k, v) in kvs {
            let Some(k) = k else { continue };
            let k = self.value(k, kt);
            let v = self.next_part(v, vt, fixed_v);
            if !fixed_v && vt.is_some_and(|t| self.makes_record(t, v.ty, span)) {
                self.go_back(&before);
                return self.dict_literal(kvs, hint, span);
            }
            for (x, common, fixed) in [(&k, &mut kt, fixed_k), (&v, &mut vt, fixed_v)] {
                if fixed {
                    continue;
                }
                let j = match *common {
                    None => Some(x.ty),
                    Some(c) if std::ptr::eq(x, &v) || !self.strict => self.join_parts(c, x.ty, x.span),
                    Some(c) => self.join_types(c, x.ty),
                };
                match j {
                    Some(t) => *common = Some(t),
                    None => {
                        let (a, b) = (self.show(common.unwrap_or(ERROR)), self.show(x.ty));
                        let d = Diag::error(
                            x.span,
                            format!("entries must have one type: `{a}` and `{b}` do not go together"),
                            format!("isi dict berbeda tipe: `{a}` dan `{b}`"),
                        );
                        let d = match self.struct_for(kvs) {
                            Some((fields, values)) => {
                                let field = fields.split(':').next().unwrap_or_default();
                                let begin = format!("describe it with `struct Item: {fields}`");
                                // One of these for a list of such dicts is enough.
                                if self.cxr().diags.iter().any(|d| d.help.as_ref().is_some_and(|h| h.en.starts_with(&begin))) {
                                    return TExpr::error(span);
                                }
                                d.help(
                                    format!("{begin}, create it with `Item({values})` and read `item.{field}`; with `import json` at the top, dicts may mix types as in JSON"),
                                    format!("jelaskan dengan `struct Item: {fields}`, buat dengan `Item({values})` dan baca `item.{field}`; dengan `impor json` di awal berkas, isi dict boleh campuran seperti JSON"),
                                )
                            }
                            None => d.help(
                                "all keys have one type and all values too; use a struct for different ones; with `import json` at the top, dicts may mix types as in JSON",
                                "semua kunci satu tipe dan semua nilai satu tipe; pakai struct kalau berbeda; dengan `impor json` di awal berkas, isi dict boleh campuran seperti JSON",
                            ),
                        };
                        self.diag(d);
                        return TExpr::error(span);
                    }
                }
            }
            items.push((k, v));
        }
        if let (Some(k), Some(v), false) = (kt, vt, fixed_v) {
            let functions = items.iter().any(|x| matches!(self.t.kind_ref(x.1.ty), TyK::Func(..)));
            if self.is_json(v) && (functions || kvs.iter().any(|e| is_mixture(&e.1))) {
                let k = self.concrete(k);
                let k = self.t.zonk(k);
                self.go_back(&before);
                let ty = self.json_type().map(|v| self.t.dict(k, v));
                return self.dict_literal(kvs, ty, span);
            }
        }
        let mut fix = |t: Option<Ty>, slot: u32| {
            let t = t.unwrap_or(ERROR);
            if *self.t.kind_ref(t) == TyK::NoneT {
                let v = self.open(span, slot);
                self.t.optional(v)
            } else {
                t
            }
        };
        let (mut kt, mut vt) = (fix(kt, 0), fix(vt, records::VALUES));
        if !fixed_v {
            self.note_ints(vt, &kvs.iter().map(|e| e.1.span).collect::<Vec<_>>(), span);
        }
        for (fixed, t, slot) in [(fixed_k, &mut kt, 0), (fixed_v, &mut vt, records::VALUES)] {
            if !fixed && (self.is_class(*t) || self.may_mix(*t) && !self.open_count(*t)) {
                let v = self.open(span, slot);
                if self.t.open_var(v).is_none() || self.t.unify(v, *t) {
                    *t = v;
                }
            }
        }
        let items = items
            .into_iter()
            .map(|(k, v)| (self.coerce(k, kt, &Why::Part), self.coerce(v, vt, &Why::Part)))
            .collect();
        self.need_key(kt, want.is_some(), span);
        let ty = self.t.dict(kt, vt);
        TExpr::new(TK::DictLit(items), ty, span)
    }

    fn fstring(&mut self, parts: &'a [FPart], span: Span) -> TExpr {
        let mut out = vec![];
        for p in parts {
            match p {
                FPart::Lit(s) => out.push(TExpr::new(TK::Str(s.clone()), STR, span)),
                FPart::Expr { expr, spec } => {
                    self.cx().as_text = spec.is_none().then_some(expr.span);
                    let x = self.value(expr, None);
                    match spec {
                        Some(spec) => out.push(match self.format_direct(x, spec) {
                            Ok(text) => text,
                            Err(x) => {
                                let spec = TExpr::new(TK::Str(spec.clone()), STR, expr.span);
                                self.prelude_call("__format", vec![x, spec], expr.span)
                            }
                        }),
                        None => {
                            let x = self.view_text(expr, x);
                            out.push(self.shown_text(x));
                        }
                    }
                }
                FPart::Computed { expr, spec } => {
                    let x = self.value(expr, None);
                    let x = self.plain_value(x);
                    let spec = self.value(spec, None);
                    out.push(self.prelude_call("__format", vec![x, spec], expr.span));
                }
            }
        }
        match out.len() {
            0 => str_lit("", span),
            _ => TExpr::new(TK::Concat(out), STR, span),
        }
    }

    pub fn to_str(&mut self, x: TExpr) -> TExpr {
        let (ty, span) = (self.concrete(x.ty), x.span);
        match self.t.get(ty) {
            TyK::Str => return x,
            TyK::Error => return TExpr { ty: STR, ..x },
            TyK::NoneT => return after(x, str_lit("none", span)),
            _ if self.coro_result(ty).is_some() => self.text_of_coroutine(span),
            _ => {}
        }
        self.need(Op::Str, ty, span);
        TExpr::new(TK::ToStr(TExpr { ty, ..x }.boxed()), STR, span)
    }

    // ------------------------------------------------------------ indexing

    pub fn index_place(&mut self, o: TExpr, index: &'a Expr, why: &Why, span: Span) -> TExpr {
        self.item(o, index, false, why, span)
    }

    /// `o[index]`. `read`: its value is wanted, nothing is stored there.
    fn item(&mut self, o: TExpr, index: &'a Expr, read: bool, why: &Why, span: Span) -> TExpr {
        let o = self.needed(o, Use::Item);
        match self.kind(o.ty) {
            TyK::Error | TyK::Never => {
                self.expr(index, None);
                TExpr::error(span)
            }
            TyK::Var(_) => {
                self.unknown_type(&o);
                TExpr::error(span)
            }
            TyK::List(t) => {
                let i = self.expr(index, Some(INT));
                if self.is_slice(i.ty) {
                    return self.slice_by(o, i, span);
                }
                let i = self.coerce(i, INT, &Why::Index);
                TExpr::new(TK::Index(o.boxed(), i.boxed(), false), t, span)
            }
            TyK::Dict(k, v) => {
                let i = self.expr(index, Some(k));
                let (setup, o, i) = if read { self.any_key(o, i, k) } else { (vec![], o, i) };
                let i = self.coerce(i, k, why);
                self.need(Op::Repr, k, span);
                self.note_key(i.ty);
                block(setup, TExpr::new(TK::DictIndex(o.boxed(), i.boxed()), v, span))
            }
            TyK::Str => {
                let i = self.expr(index, Some(INT));
                if self.is_slice(i.ty) {
                    return self.slice_by(o, i, span);
                }
                let i = self.coerce(i, INT, &Why::Index);
                builtin(Builtin::StrIndex, vec![o, i], STR, span)
            }
            TyK::Nom(..) if self.is_named_tuple(o.ty) && self.find_method(o.ty, "__getitem__", None).is_none() => {
                let all = self.plain_tuple(o);
                self.item(all, index, read, &Why::Index, span)
            }
            TyK::Tuple(ts) => {
                let v = match &index.kind {
                    ExprKind::Int(v) => Some(*v as i128),
                    ExprKind::Unary(ast::UnOp::Neg, a) => match &a.kind {
                        ExprKind::Int(v) => Some(-(*v as i128)),
                        _ => None,
                    },
                    _ => None,
                };
                let Some(v) = v.or_else(|| self.fixed_int(index).map(i128::from)) else {
                    let i = self.expr_to(index, INT, &Why::Index);
                    return self.tuple_index(o, &ts, i, span).unwrap_or_else(|| {
                        self.diag(super::tuples::need_literal_index(index.span));
                        TExpr::error(span)
                    });
                };
                let n = ts.len() as i128;
                let i = if v < 0 { v + n } else { v };
                if i < 0 || i >= n {
                    let d = Diag::error(
                        index.span,
                        format!("index {v} is outside this tuple of {n}"),
                        format!("indeks {v} di luar tuple yang berisi {n} elemen ini"),
                    );
                    let x = self.mistake(Raised::Index, false, "tuple index out of range".into(), d, span);
                    return match ts.first() {
                        Some(t) => self.mistake_as(x, *t),
                        None => x,
                    };
                }
                TExpr::new(TK::TupleField(o.boxed(), i as u32), ts[i as usize], span)
            }
            TyK::Nom(..) if self.find_method(o.ty, "__getitem__", None).is_some() => {
                self.method_call_ast(o, "__getitem__", std::slice::from_ref(index), span)
            }
            TyK::Optional(_) => {
                let shown = self.show(o.ty);
                self.diag(
                    Diag::error(
                        o.span,
                        format!("this value may be none (`{shown}`), so it cannot be indexed"),
                        format!("nilai ini mungkin kosong (`{shown}`), jadi tidak bisa diindeks"),
                    )
                    .help("test it with `is not none` first, or write `x![i]`", "periksa dulu dengan `is not none`, atau tulis `x![i]`"),
                );
                TExpr::error(span)
            }
            _ => {
                let shown = self.show(o.ty);
                let d = Diag::error(o.span, format!("`{shown}` cannot be indexed"), format!("`{shown}` tidak bisa diindeks"));
                let d = self.about_generator(d, o.ty);
                let text = format!("'{}' object is not subscriptable", self.python_name(o.ty));
                self.mistake(Raised::Type, false, text, d, span)
            }
        }
    }

    fn index_expr(&mut self, e: &'a Expr, obj: &'a Expr, index: &'a Expr, want: Option<Ty>, wide: bool) -> TExpr {
        let entry = self.static_entry(obj);
        if let Some(d) = entry.as_ref().and_then(|en| en.ty).filter(|d| self.lists_values(*d)) {
            // `Color["RED"]`
            let ty = self.open_type(d, None, e.span);
            let args = vec![CallArg { name: None, value: Av::E(index) }];
            if let Ok(x) = self.enum_lookup(ty, "__named__", args, e.span) {
                return x;
            }
        }
        if entry.is_some_and(|en| en.ty.is_some() || !en.funcs.is_empty()) {
            // `Stack[int]` as a value: a constructor.
            return self.lambda(LamSrc::Name(e), want, e.span);
        }
        let o = self.value(obj, None);
        let place = self.item(o, index, true, &Why::Index, e.span);
        if wide { place } else { self.narrowed(place) }
    }

    fn slice_expr(&mut self, obj: &'a Expr, [lo, hi, step]: [Option<&'a Expr>; 3], want: Option<Ty>, span: Span) -> TExpr {
        let o = self.value(obj, want.filter(|w| matches!(self.t.kind_ref(*w), TyK::List(_))));
        let o = self.needed(o, Use::Item);
        if let Some(get) = self.takes_slice(o.ty, "__getitem__", "__slice__") {
            let parts = self.slice_object([lo, hi, step], span);
            return self.method_call_typed(o, get, vec![parts], span);
        }
        let sliced = self.find_method(o.ty, "__slice__", None).is_some();
        let o = if sliced { o } else { self.plain_tuple(o) };
        let kind = self.kind(o.ty);
        if let TyK::Tuple(ts) = &kind {
            let parts = self.slice_bounds([lo, hi, step], span);
            return self.tuple_slice(o, ts, parts, span).unwrap_or_else(|| {
                self.diag(super::tuples::need_literal_index(span));
                TExpr::error(span)
            });
        }
        let ok = matches!(kind, TyK::Str | TyK::List(_)) || (matches!(kind, TyK::Nom(..)) && self.find_method(o.ty, "__slice__", None).is_some());
        if !ok {
            if !matches!(kind, TyK::Error) {
                let shown = self.show(o.ty);
                let d = Diag::error(o.span, format!("`{shown}` cannot be sliced"), format!("`{shown}` tidak bisa diiris"));
                let d = self.about_generator(d, o.ty);
                self.diag(d);
            }
            return TExpr::error(span);
        }
        if step.is_none() && matches!(kind, TyK::Str | TyK::List(_)) {
            let ty = o.ty;
            let lo = match lo {
                Some(e) => self.bound(e, 0),
                None => int_lit(0, span),
            };
            // Larger than every length and still exact in JavaScript.
            const END: i128 = (1 << 53) - 1;
            let hi = match hi {
                Some(e) => self.bound(e, END),
                None => int_lit(END, span),
            };
            let op = if kind == TyK::Str { Builtin::StrSlice } else { Builtin::ListSlice };
            return builtin(op, vec![o, lo, hi], ty, span);
        }
        let parts = self.slice_bounds([lo, hi, step], span);
        self.method_call_typed(o, "__slice__", parts, span)
    }

    pub(super) fn is_slice(&mut self, t: Ty) -> bool {
        matches!(self.t.kind_ref(t), &TyK::Nom(d, _) if self.d.scopes[0].get("slice").and_then(|e| e.ty) == Some(d))
    }

    /// `s` of `xs[s] = ys` and `del xs[s]` for a list if it is a slice: its start, stop and step.
    pub(super) fn slice_in(&mut self, index: &'a Expr) -> Option<Vec<TExpr>> {
        if !matches!(index.kind, ExprKind::Name(_) | ExprKind::Attr { .. }) {
            return None;
        }
        let at = self.moment();
        let s = self.value(index, None);
        if !self.is_slice(s.ty) {
            self.go_back(&at);
            return None;
        }
        Some((0..3).map(|i| self.prelude_call("__slice_part", vec![s.clone(), int_lit(i, s.span)], s.span)).collect())
    }

    /// `xs[s]` with `s = slice(1, 3)`
    fn slice_by(&mut self, o: TExpr, s: TExpr, span: Span) -> TExpr {
        self.prelude_call("__sliced", vec![o, s], span)
    }

    /// The object that `xs[1:3]` gives to the program's own `__getitem__`.
    pub(super) fn slice_object(&mut self, parts: [Option<&'a Expr>; 3], span: Span) -> TExpr {
        let parts = self.slice_bounds(parts, span);
        self.prelude_call("__slice_of", parts, span)
    }

    /// `method` (such as `__getitem__`) where a class of the program has it, its key is not declared as something else, and
    /// nothing nearer knows slices (`special`).
    pub(super) fn takes_slice(&mut self, t: Ty, method: &'static str, special: &str) -> Option<&'static str> {
        let (f, _) = self.find_method(t, method, None)?;
        if self.d.func(f).is_std {
            return None;
        }
        let other = self.find_method(t, special, None).is_some_and(|(g, _)| !self.d.func(g).is_std);
        let key = self.d.func(f).def.params.get(1).and_then(|p| p.ty.as_ref());
        let fits = key.is_none_or(|t| matches!(&t.kind, ast::TypeExprKind::Name { path, .. } if path.last().is_some_and(|n| &*n.name == "slice")));
        (fits && !other).then_some(method)
    }

    /// Start, end and step as `int?`; none means missing.
    pub(super) fn slice_bounds(&mut self, parts: [Option<&'a Expr>; 3], span: Span) -> Vec<TExpr> {
        let opt = self.t.optional(INT);
        let bound = |p: Option<&'a Expr>| match p {
            Some(e) => self.expr_to(e, opt, &Why::Index),
            None => TExpr::new(TK::None, opt, span),
        };
        parts.into_iter().map(bound).collect()
    }

    /// A slice bound may be `none`, meaning it is missing.
    fn bound(&mut self, e: &'a Expr, missing: i128) -> TExpr {
        let x = self.expr(e, Some(INT));
        match self.kind(x.ty) {
            TyK::NoneT => after(x, int_lit(missing, e.span)),
            TyK::Optional(_) => {
                let opt = self.t.optional(INT);
                let x = self.coerce(x, opt, &Why::Index);
                let (st, r) = self.temp("b", x);
                let c = TK::Cond(is_none(r.clone()).boxed(), int_lit(missing, e.span).boxed(), unwrap(r, INT, false).boxed());
                block(vec![st], TExpr::new(c, INT, e.span))
            }
            _ => self.coerce(x, INT, &Why::Index),
        }
    }

    // ---------------------------------------------------------- conditions

    /// A value of the type can be false in a condition, as 0 and "" are.
    fn may_be_false(&mut self, t: Ty) -> bool {
        let t = self.concrete(t);
        match self.t.get(t) {
            TyK::Bool | TyK::Int(_) | TyK::Float(_) | TyK::Str | TyK::List(_) | TyK::Dict(..) | TyK::Set(_) => true,
            _ => ["__is_none__", "__bool__", "__len__"].iter().any(|m| self.find_method(t, m, Some(0)).is_some()),
        }
    }

    /// Truth value of any expression.
    pub fn truthy(&mut self, x: TExpr) -> TExpr {
        let span = x.span;
        let ty = self.concrete(x.ty);
        let zero_len = |x: TExpr, op: Builtin| binary(BinOp::Ne, builtin(op, vec![x], INT, span), int_lit(0, span));
        match self.t.get(ty) {
            TyK::Bool => x,
            TyK::Error => TExpr { ty: BOOL, ..x },
            TyK::Never => self.coerce(x, BOOL, &Why::Value),
            TyK::NoneT => after(x, boolean(false, span)),
            TyK::Int(_) => {
                let zero = TExpr::new(TK::Int(0), ty, span);
                binary(BinOp::Ne, TExpr { ty, ..x }, zero)
            }
            TyK::Float(_) => {
                let zero = TExpr::new(TK::Float(0.0), ty, span);
                binary(BinOp::Ne, x, zero)
            }
            TyK::Str => zero_len(x, Builtin::StrLen),
            TyK::List(_) => zero_len(x, Builtin::ListLen),
            TyK::Dict(..) => zero_len(x, Builtin::DictLen),
            TyK::Set(_) => zero_len(x, Builtin::SetLen),
            // `if not user.get("name")`: neither none nor "" is true.
            TyK::Optional(t) if self.may_be_false(t) => {
                let (st, r) = self.hoist(x, "o");
                let inside = self.truthy(unwrap(r.clone(), t, false));
                block(st, and(not(is_none(r)), inside))
            }
            TyK::Optional(_) => not(is_none(x)),
            TyK::Tuple(ts) => block(vec![TStmt { kind: TS::Expr(x), span }], boolean(!ts.is_empty(), span)),
            // `not seen.add(x)`: the result is none.
            TyK::Unit => block(vec![TStmt { kind: TS::Expr(x), span }], boolean(false, span)),
            TyK::Var(_) => {
                self.unknown_type(&x);
                TExpr::error(span)
            }
            _ if self.outcome(ty).is_some() && !self.cxr().env.is_std => self.outcome_truth(x),
            _ => {
                if self.find_method(ty, "__bool__", None).is_some() {
                    let r = self.method_call_typed(x, "__bool__", vec![], span);
                    return self.coerce(r, BOOL, &Why::Value);
                }
                if self.find_method(ty, "__len__", None).is_some() {
                    let r = self.method_call_typed(x, "__len__", vec![], span);
                    let r = self.coerce(r, INT, &Why::Value);
                    return binary(BinOp::Ne, r, int_lit(0, span));
                }
                let shown = self.show(ty);
                if self.always_true(ty) {
                    // Known not to be none, like `o` after `if o is None: o = other`.
                    if !matches!(x.kind, TK::Unwrap(..)) && self.has_one_form() {
                        let d = Diag::warning(
                            span,
                            format!("this condition is always true: a `{shown}` is never none or empty"),
                            format!("syarat ini selalu benar: `{shown}` tidak pernah none atau kosong"),
                        );
                        let d = if self.coro_result(ty).is_some() { self.about_coroutine(d, ty) } else { d };
                        self.diag(d);
                    }
                    return block(vec![TStmt { kind: TS::Expr(x), span }], boolean(true, span));
                }
                self.diag(
                    Diag::error(
                        span,
                        format!("a value of type `{shown}` is not a condition"),
                        format!("nilai bertipe `{shown}` tidak bisa menjadi syarat"),
                    )
                    .help(
                        "compare it with something, or define `__bool__`",
                        "bandingkan dengan sesuatu, atau definisikan `__bool__`",
                    ),
                );
                TExpr::error(span)
            }
        }
    }

    /// Functions, and objects that do not define their truth value.
    fn always_true(&mut self, ty: Ty) -> bool {
        match self.t.get(ty) {
            TyK::Func(..) => true,
            TyK::Nom(d, _) if self.d.ty(d).kind != TypeKind::Enum => {
                let mut todo = self.d.ty(d).children.clone();
                while let Some(c) = todo.pop() {
                    let c = self.d.ty(c);
                    if ["__bool__", "__len__"].iter().any(|m| c.methods.contains_key(*m)) {
                        return false;
                    }
                    todo.extend(&c.children);
                }
                !["__bool__", "__len__"].iter().any(|m| self.find_method(ty, m, None).is_some())
            }
            _ => false,
        }
    }

    /// Checks a condition and what it proves in each branch. The current flow state is used up;
    /// the caller continues with `yes` or `no`.
    pub fn cond(&mut self, e: &'a Expr) -> Cond {
        self.cond_part(e, false)
    }

    /// `part`: `e` is the right side of `and` or `or`. A call without a result counts as false there,
    /// as in `if x in seen or seen.add(x)`.
    fn cond_part(&mut self, e: &'a Expr, part: bool) -> Cond {
        let span = e.span;
        match &e.kind {
            ExprKind::Bool(b) => {
                let here = self.cxr().flow.clone();
                // What is known stays known, so that the branch nobody takes still compiles.
                let dead = Flow { dead: true, ..here.clone() };
                let (yes, no) = if *b { (here, dead) } else { (dead, here) };
                Cond { expr: boolean(*b, span), yes, no, known: None }
            }
            ExprKind::Not(a) => {
                let c = self.cond(a);
                Cond { expr: TExpr { span, ..not(c.expr) }, yes: c.no, no: c.yes, known: c.known.map(|k| !k) }
            }
            ExprKind::And(a, b) => {
                let x = self.cond(a);
                if x.known == Some(false) {
                    return x;
                }
                self.cx().flow = x.yes;
                let y = self.cond_part(b, true);
                let known = match (x.known, y.known) {
                    (_, Some(false)) => Some(false),
                    (Some(true), k) => k,
                    _ => None,
                };
                Cond { expr: TExpr { span, ..and(x.expr, y.expr) }, yes: y.yes, no: x.no.join(y.no), known }
            }
            ExprKind::Or(a, b) => {
                let x = self.cond(a);
                if x.known == Some(true) {
                    return x;
                }
                self.cx().flow = x.no;
                let y = self.cond_part(b, true);
                let known = match (x.known, y.known) {
                    (_, Some(true)) => Some(true),
                    (Some(false), k) => k,
                    _ => None,
                };
                Cond { expr: TExpr { span, ..or(x.expr, y.expr) }, yes: x.yes.join(y.yes), no: y.no, known }
            }
            ExprKind::Compare(a, rest) if rest.len() == 1 => {
                let (op, b) = &rest[0];
                let negated = matches!(op, CmpOp::Ne | CmpOp::IsNot | CmpOp::NotIn);
                if self.asks_class_name(a, *op, b) {
                    let same = self.class_name_is(a, b, span);
                    let here = std::mem::take(self.flow());
                    let expr = if negated { not(same) } else { same };
                    return Cond { expr, yes: here.clone(), no: here, known: None };
                }
                if self.asks_type(a, *op, b) {
                    let c = self.type_question(a, *op, b, span);
                    return match negated {
                        true => Cond { expr: not(c.expr), yes: c.no, no: c.yes, known: c.known.map(|k| !k) },
                        false => c,
                    };
                }
                if matches!(op, CmpOp::Is | CmpOp::IsNot | CmpOp::Eq | CmpOp::Ne) {
                    let none = |e: &Expr| matches!(e.kind, ExprKind::None);
                    let test = if none(b) {
                        Some(self.none_test(a, span))
                    } else if none(a) {
                        Some(self.none_test(b, span))
                    } else if matches!(op, CmpOp::Is | CmpOp::IsNot) && self.names_type(b) {
                        Some(self.is_type(a, b, span))
                    } else {
                        None
                    };
                    if let Some(c) = test {
                        return if negated {
                            Cond { expr: not(c.expr), yes: c.no, no: c.yes, known: c.known.map(|k| !k) }
                        } else {
                            c
                        };
                    }
                }
                self.plain_cond(e)
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Name(n) = &callee.kind {
                    let builtin = match self.resolve(n) {
                        Res::Entry(en) => en.builtin,
                        _ => None,
                    };
                    if builtin == Some(Bi::IsInstance) && args.len() == 2 {
                        return self.is_instance(&args[0].value, &args[1].value, span);
                    }
                    if let (Some(Bi::HasAttr), [x, ast::Arg { value: Expr { kind: ExprKind::Str(m), .. }, .. }]) = (builtin, &args[..]) {
                        return self.has_attr(&x.value, m, span);
                    }
                    if let (Some(Bi::IsData), [ast::Arg { name: None, value }]) = (builtin, &args[..]) {
                        return self.data_test(value, e.span);
                    }
                    if let (Some(Bi::Callable), [ast::Arg { name: None, value }]) = (builtin, &args[..]) {
                        return self.callable(value, span);
                    }
                    if self.cxr().env.is_std {
                        if let Some(k) = self.static_call(n, args) {
                            let here = self.cxr().flow.clone();
                            return Cond { expr: boolean(k, span), yes: here.clone(), no: here, known: Some(k) };
                        }
                    }
                }
                let x = self.expr_wide(e);
                if part && *self.t.kind_ref(x.ty) == TyK::Unit {
                    let here = std::mem::take(self.flow());
                    let expr = block(vec![TStmt { kind: TS::Expr(x), span }], boolean(false, span));
                    return Cond { expr, yes: here.clone(), no: here, known: None };
                }
                self.cond_of(x)
            }
            _ => self.plain_cond(e),
        }
    }

    /// `callable(x)`: the type tells.
    fn callable(&mut self, x: &'a Expr, span: Span) -> Cond {
        let known = match &x.kind {
            // A method or a function, whose parameters may have no types yet.
            ExprKind::Name(n) if matches!(self.resolve(n), Res::Entry(en) if en.is_callable()) => Some(true),
            ExprKind::Attr { obj, name, optional: false } if self.static_entry(obj).is_none() && !super::calls::is_super(obj) => {
                let o = self.expr_wide(obj);
                let ty = self.concrete(o.ty);
                self.find_method(ty, &name.name, None).filter(|f| !self.d.func(f.0).marks.getter).map(|_| true)
            }
            _ => None,
        };
        let is = match known {
            Some(b) => b,
            None => {
                let v = self.expr_wide(x);
                let ty = self.concrete(v.ty);
                if self.t.open_var(ty).is_some() && self.put_off(ty, x.span) {
                    let here = std::mem::take(self.flow());
                    return Cond { expr: boolean(false, span), yes: here.clone(), no: here, known: None };
                }
                if let &TyK::Optional(t) = self.t.kind_ref(ty) {
                    if self.is_callable(t) {
                        let path = self.test_path(&v);
                        let no = self.cxr().flow.clone();
                        if let Some(p) = path {
                            self.set_narrow(p, t);
                        }
                        let yes = std::mem::take(self.flow());
                        let expr = not(is_none(v));
                        return Cond { expr, yes, no, known: None };
                    }
                }
                if self.is_json(ty) {
                    let expr = self.method_call_typed(v, "__can_run__", vec![], span);
                    let yes = self.cxr().flow.clone();
                    let no = std::mem::take(self.flow());
                    return Cond { expr, yes, no, known: None };
                }
                self.is_callable(ty)
            }
        };
        let here = std::mem::take(self.flow());
        Cond { expr: boolean(is, span), yes: here.clone(), no: here, known: Some(is) }
    }

    /// `hasattr(x, "name")`: known now, unless only some subclasses have it.
    fn has_attr(&mut self, x: &'a Expr, m: &str, span: Span) -> Cond {
        // `super().save() if hasattr(super(), "save") else none` in a class that is a part of others
        if let Some(base) = self.super_base(x) {
            let has = base.is_some_and(|t| self.find_method(t, m, None).is_some_and(|f| !self.is_implied(f.0)) || self.field(t, m).is_some());
            let here = std::mem::take(self.flow());
            return Cond { expr: boolean(has, span), yes: here.clone(), no: here, known: Some(has) };
        }
        if let Some(has) = self.class_has(x, m) {
            let here = std::mem::take(self.flow());
            return Cond { expr: boolean(has, span), yes: here.clone(), no: here, known: Some(has) };
        }
        let v = self.expr_wide(x);
        if v.is_simple() || matches!(v.kind, TK::Error) {
            return self.has_attr_of(v, x.span, m, span);
        }
        // `hasattr(shapes[0], "side")`: its class may have to be tested.
        let (first, v) = self.temp("v", v);
        let c = self.has_attr_of(v, x.span, m, span);
        if c.known.is_some() {
            return c;
        }
        Cond { expr: block(vec![first], c.expr), ..c }
    }

    /// `hasattr(Dog, "bark")`, `hasattr(Color, "RED")`: what the class itself has, not its objects.
    fn class_has(&mut self, x: &'a Expr, m: &str) -> Option<bool> {
        const ALL: &[&str] = &[
            "__name__", "__qualname__", "__module__", "__doc__", "__class__", "__init__", "__new__", "__eq__", "__ne__", "__hash__", "__str__", "__repr__", "__mro__",
            "__bases__", "__subclasses__", "mro", "__dict__",
        ];
        if self.cxr().env.is_std || self.strict || !self.names_type(x) {
            return None;
        }
        let Some(d) = self.static_entry(x).and_then(|en| en.ty) else {
            let t = self.basic_type(x)?;
            return Some(ALL.contains(&m) && m != "__dict__" || self.find_method(t, m, None).is_some());
        };
        if self.is_std_mod(self.d.ty(d).module) || !matches!(self.d.ty(d).kind, TypeKind::Class | TypeKind::Struct | TypeKind::Enum) {
            return None;
        }
        let mut at = Some(d);
        while let Some(t) = at.map(|d| self.d.ty(d)) {
            let own = t.methods.get(m).is_some_and(|fs| !fs.iter().all(|f| self.is_implied(*f))) || t.consts.iter().any(|c| &*c.0 == m);
            let values = t.fields.iter().chain(&t.defaults).any(|f| &*f.name == m && f.default.is_some());
            if own || values || t.variants.iter().any(|v| v.is_named(m)) || t.kind == TypeKind::Enum && m == "__members__" {
                return Some(true);
            }
            at = t.base_decl;
        }
        Some(ALL.contains(&m))
    }

    fn has_attr_of(&mut self, v: TExpr, at: Span, m: &str, span: Span) -> Cond {
        let ty = self.concrete(v.ty);
        let plain = match self.t.get(ty) {
            TyK::Optional(p) => p,
            _ => ty,
        };
        if self.t.open_var(ty).is_some() && self.put_off(ty, at) {
            let here = std::mem::take(self.flow());
            return Cond { expr: boolean(false, span), yes: here.clone(), no: here, known: None };
        }
        if let Some((i, t)) = self.field(plain, m) {
            if v.is_simple() && self.late_field(plain, i).is_some() {
                if ty == plain {
                    return self.cond_of_test(TExpr::new(TK::Field(v.boxed(), i), t, span));
                }
                let no = self.cxr().flow.clone();
                if let Some(p) = self.test_path(&v) {
                    self.set_narrow(p, plain);
                }
                let c = self.cond_of_test(TExpr::new(TK::Field(unwrap(v.clone(), plain, false).boxed(), i), t, span));
                return Cond { expr: TExpr { span, ..and(not(is_none(v)), c.expr) }, no, ..c };
            }
        }
        if m == "__dict__" && self.is_json(ty) && !self.strict {
            let expr = self.method_call_typed(v, "__has_dict", vec![], span);
            let here = std::mem::take(self.flow());
            return Cond { expr, yes: here.clone(), no: here, known: None };
        }
        if v.is_simple() && (self.is_json(ty) && self.find_method(ty, m, None).is_none() || matches!(self.t.kind_ref(ty), TyK::Func(..))) {
            if let Some(expr) = self.value_has(&v, m, span) {
                let here = std::mem::take(self.flow());
                return Cond { expr: TExpr { span, ..expr }, yes: here.clone(), no: here, known: None };
            }
        }
        let own = |s: &Self| matches!(s.t.kind_ref(plain), &TyK::Nom(d, _) if matches!(s.d.ty(d).kind, TypeKind::Class | TypeKind::Struct) && !s.is_std_mod(s.d.ty(d).module));
        let has = self.find_method(plain, m, None).is_some_and(|f| !self.is_implied(f.0)) || self.field(plain, m).is_some() || m == "__dict__" && own(self);
        let mut below = vec![];
        let mut todo = match self.t.get(plain) {
            TyK::Nom(d, _) if !has && v.is_simple() => self.d.real_children(d),
            _ => vec![],
        };
        while let Some(d) = todo.pop() {
            if self.d.has_member(d, m) {
                if self.d.ty(d).generics.is_empty() {
                    let t = self.t.mk(TyK::Nom(d, Rc::from([])));
                    if !below.contains(&t) {
                        below.push(t);
                    }
                }
            } else {
                todo.extend(self.d.real_children(d));
            }
        }
        let test = |v: &TExpr, t: Ty| TExpr::new(TK::IsInstance(v.clone().boxed(), t), BOOL, span);
        if let (false, true, Some((f, owner))) = (has, ty == plain, self.find_method(plain, &hook(HAS, m), Some(0))) {
            let declared = below.into_iter().map(|t| test(&v, t)).reduce(or);
            let asked = self.call_fn(f, Some(owner), Some(v), &[], vec![], None, span);
            let here = std::mem::take(self.flow());
            let expr = declared.into_iter().chain([asked]).reduce(or).unwrap_or(boolean(false, span));
            return Cond { expr: TExpr { span, ..expr }, yes: here.clone(), no: here, known: None };
        }
        let path = self.test_path(&v);
        let no = self.cxr().flow.clone();
        // `hasattr(p, "x")` for a `p` that may be none has to look.
        if below.is_empty() && (!has || ty == plain) {
            let here = std::mem::take(self.flow());
            return Cond { expr: boolean(has, span), yes: here.clone(), no: here, known: Some(has) };
        }
        let to = match below[..] {
            [t] => t,
            _ => plain,
        };
        if let Some(p) = path {
            self.set_narrow(p, to);
        }
        let yes = std::mem::take(self.flow());
        let value = if ty == plain { v.clone() } else { unwrap(v.clone(), plain, false) };
        let all = below.into_iter().map(|t| test(&value, t)).reduce(or).unwrap_or(boolean(has, span));
        let expr = if ty == plain { all } else { and(not(is_none(v)), all) };
        Cond { expr: TExpr { span, ..expr }, yes, no, known: None }
    }

    /// Compile-time functions of the library.
    fn static_call(&mut self, name: &str, args: &'a [ast::Arg]) -> Option<bool> {
        match (name, args) {
            ("__is_js_host", []) => Some(self.target != Target::Native),
            // Ints have 53 bits.
            ("__is_js", []) => Some(self.target == Target::Js),
            // `wear test` has made the program.
            ("__is_tested", []) => Some(self.loaded.tested),
            ("__has_method", [x, m]) => {
                let ExprKind::Str(m) = &m.value.kind else { return None };
                let x = self.expr(&x.value, None);
                let ty = self.concrete(x.ty);
                Some(self.find_method(ty, m, None).is_some())
            }
            // A data class, or a class with such classes below it.
            ("__may_be_data", [x]) => {
                let x = self.expr(&x.value, None);
                let ty = self.concrete(x.ty);
                Some(self.may_be_data(ty))
            }
            ("__only_stops", [x]) => {
                let x = self.expr(&x.value, None);
                let ty = self.concrete(x.ty);
                Some(self.only_stops(ty))
            }
            // One of the arguments makes its elements when they are asked for, and may be endless.
            ("__is_lazy", args) => {
                let mut found = false;
                for a in args {
                    let x = self.expr(&a.value, None);
                    found |= self.is_lazy(x.ty);
                }
                Some(found)
            }
            ("__is_sequence", [x]) => {
                let x = self.expr(&x.value, None);
                Some(self.is_sequence(x.ty))
            }
            // Several variables can hold the same one: a list, a dict, a set or an object of a class.
            ("__is_shared", [x]) => {
                let x = self.expr(&x.value, None);
                let ty = self.concrete(x.ty);
                Some(matches!(self.t.kind_ref(ty), TyK::List(_) | TyK::Dict(..) | TyK::Set(_)) || self.is_class(ty))
            }
            ("__is_fixed" | "__is_flat", [x]) => {
                let x = self.expr(&x.value, None);
                let ty = self.concrete(x.ty);
                Some(if name == "__is_flat" { self.is_flat(ty) } else { self.is_lasting(ty, &mut vec![]) })
            }
            // A tuple with one type for each place.
            ("__is_parts", [x]) => {
                let x = self.expr(&x.value, None);
                let ty = self.concrete(x.ty);
                Some(matches!(self.t.kind_ref(ty), TyK::Tuple(_)))
            }
            // Whether `__send` can write the values of this type, or most of them.
            ("__is_sendable", [x]) => {
                let v = self.expr(&x.value, None);
                let ty = self.concrete(v.ty);
                Some(!(self.t.has_vars(ty) && self.put_off(ty, x.value.span)) && self.is_sendable(ty))
            }
            ("__is_bound", [x]) => {
                let x = self.expr(&x.value, None);
                Some(self.is_bound(x.ty))
            }
            ("__is_class" | "__is_whole" | "__is_function" | "__has_names" | "__has_any" | "__takes_int" | "__can_hash", [x]) => {
                let x = self.expr(&x.value, None);
                let ty = self.concrete(x.ty);
                Some(match name {
                    "__is_class" => self.is_class(ty),
                    "__takes_int" => self.takes_int(ty),
                    // The members of an enum without values of their own.
                    "__can_hash" => matches!(self.t.kind_ref(ty), &TyK::Nom(d, _) if self.d.ty(d).kind == TypeKind::Enum && self.d.ty(d).variants.iter().all(|v| v.fields.is_empty())),
                    "__is_whole" => matches!(self.t.kind_ref(ty), TyK::Int(_)),
                    // A set of `Json` or a dict with such values.
                    "__has_any" => matches!(self.t.kind_ref(ty), &(TyK::Set(t) | TyK::Dict(_, t)) if self.is_json(t)),
                    "__is_function" => matches!(self.t.kind_ref(ty), TyK::Func(..)),
                    _ => matches!(self.t.kind_ref(ty), &TyK::Dict(k, _) if *self.t.kind_ref(k) == TyK::Str || self.t.has_vars(k)),
                })
            }
            ("__holds_any", []) => Some(self.holds_any()),
            ("__unpacks_data", []) => Some(self.loaded.unpacks),
            // Some object that the program puts into a `Json` has this method.
            ("__some_have", [m]) => {
                let ExprKind::Str(m) = &m.value.kind else { return None };
                Some(self.some_have(m))
            }
            ("__adds_zero", [x]) => {
                let x = self.expr(&x.value, None);
                Some(self.adds_zero(x))
            }
            // The type of `x`, which is not evaluated, is some `T?`.
            ("__takes_none", [x]) => {
                let x = self.expr(&x.value, None);
                let ty = self.concrete(x.ty);
                Some(matches!(self.t.kind_ref(ty), TyK::Optional(_)))
            }
            // An object of a class or a struct.
            ("__is_object", [x]) => {
                let x = self.expr(&x.value, None);
                let ty = self.concrete(x.ty);
                Some(matches!(self.t.kind_ref(ty), &TyK::Nom(d, _) if self.d.ty(d).kind != TypeKind::Enum))
            }
            _ => None,
        }
    }

    pub(super) fn plain_cond(&mut self, e: &'a Expr) -> Cond {
        let x = self.expr_wide(e);
        self.cond_of(x)
    }

    /// `x is not none`
    fn cond_of_test(&mut self, x: TExpr) -> Cond {
        let TyK::Optional(t) = self.kind(x.ty) else { return self.cond_of(x) };
        let path = self.test_path(&x);
        let no = self.cxr().flow.clone();
        if let Some(p) = path {
            self.set_narrow(p, t);
        }
        let yes = std::mem::take(self.flow());
        Cond { expr: TExpr { span: x.span, ..not(is_none(x)) }, yes, no, known: None }
    }

    fn cond_of(&mut self, x: TExpr) -> Cond {
        if let TyK::Optional(t) = self.kind(x.ty) {
            let path = self.test_path(&x);
            let no = self.cxr().flow.clone();
            if let Some(p) = path {
                self.set_narrow(p, t);
            }
            let yes = std::mem::take(self.flow());
            return Cond { expr: self.truthy(x), yes, no, known: None };
        }
        let known = (*self.t.kind_ref(x.ty) == TyK::NoneT).then_some(false);
        let expr = self.truthy(x);
        let here = std::mem::take(self.flow());
        Cond { expr, yes: here.clone(), no: here, known }
    }

    /// `x is none`
    fn none_test(&mut self, e: &'a Expr, span: Span) -> Cond {
        let x = self.expr_wide(e);
        let x = self.seen_place(e, x);
        let ty = self.concrete(x.ty);
        // The null of JSON data is none too. The library asks only whether there is a value.
        let (plain, optional) = match self.t.get(ty) {
            TyK::Optional(t) => (t, true),
            _ => (ty, false),
        };
        let own = !self.cxr().env.is_std && self.find_method(plain, "__is_none__", Some(0)).is_some();
        if own && !optional {
            let expr = self.method_call_typed(x, "__is_none__", vec![], span);
            let here = std::mem::take(self.flow());
            return Cond { expr, yes: here.clone(), no: here, known: None };
        }
        if let Some(t) = self.outcome(ty).filter(|t| matches!(self.t.kind_ref(*t), TyK::Optional(_))) {
            return self.outcome_is_none(x, t, span);
        }
        match self.t.get(ty) {
            TyK::Optional(t) => {
                let path = self.test_path(&x);
                let mut no = self.cxr().flow.clone();
                if let Some(p) = path {
                    self.forget(&p);
                    let yes = std::mem::replace(&mut self.cx().flow, no);
                    self.set_narrow(p, t);
                    no = std::mem::replace(&mut self.cx().flow, yes);
                }
                let expr = if own {
                    let (st, r) = self.hoist(x, "o");
                    let null = self.method_call_typed(unwrap(r.clone(), t, false), "__is_none__", vec![], span);
                    block(st, or(is_none(r), null))
                } else {
                    TExpr { span, ..is_none(x) }
                };
                let yes = std::mem::take(self.flow());
                Cond { expr, yes, no, known: None }
            }
            k => {
                if matches!(k, TyK::Var(_)) {
                    self.unknown_type(&x);
                }
                // The value is evaluated for its effects only when it has some.
                let is = matches!(k, TyK::NoneT | TyK::Unit);
                let here = std::mem::take(self.flow());
                let expr = if k == TyK::Error { boolean(is, span) } else { after(x, boolean(is, span)) };
                let known = if matches!(k, TyK::Error | TyK::Var(_)) { None } else { Some(is) };
                Cond { expr, yes: here.clone(), no: here, known }
            }
        }
    }

    /// The expression names a type (and no variable of that name is visible).
    pub fn names_type(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Name(n) => match self.resolve(n) {
                Res::Entry(en) if en.var.is_some() => false,
                Res::Entry(en) if en.ty.is_some() || en.alias.is_some() => true,
                Res::Entry(_) | Res::None => {
                    is_basic_type(n) || self.cxr().env.generics.iter().any(|g| g.0 == *n)
                        || self.any_variant(n)
                }
                _ => false,
            },
            ExprKind::Attr { obj, name, .. } => {
                self.static_entry(e).is_some_and(|en| en.ty.is_some() || en.alias.is_some())
                    || self
                        .static_entry(obj)
                        .and_then(|en| en.ty)
                        .is_some_and(|d| self.d.ty(d).variants.iter().any(|v| v.is_named(&name.name)))
            }
            ExprKind::Index { obj, .. } => self.names_type(obj),
            _ => false,
        }
    }

    /// The type that `str` or `list[int]` in `str.lower` means; `None` for declared types.
    pub fn basic_type(&mut self, e: &Expr) -> Option<Ty> {
        let name = match &e.kind {
            ExprKind::Index { obj, .. } => obj,
            _ => e,
        };
        // `string` is a type and a module.
        let is_module = self.static_entry(name).is_some_and(|en| en.module.is_some());
        let basic = matches!(&name.kind, ExprKind::Name(n) if is_basic_type(n)) && !is_module && self.names_type(name);
        if basic { self.expr_type(e) } else { None }
    }

    /// `x is T`
    fn is_type(&mut self, e: &'a Expr, t: &'a Expr, span: Span) -> Cond {
        let x = self.expr_wide(e);
        let x = self.seen_place(e, x);
        // `kind is Cat`, where `kind` is a class
        let ty = self.concrete(x.ty);
        let class = match self.static_entry(t).and_then(|en| en.ty) {
            Some(d) if matches!(self.d.ty(d).kind, TypeKind::Class) && !self.strict && !self.cxr().env.is_std => d,
            _ => return self.type_test(x, t, false, span),
        };
        if matches!(self.t.kind_ref(ty), TyK::Func(..) | TyK::Str) {
            let class = self.value(t, None);
            let same = self.cmp_typed(CmpOp::Eq, x, class, span);
            let here = std::mem::take(self.flow());
            return Cond { expr: same, yes: here.clone(), no: here, known: None };
        }
        if self.is_json(ty) && self.any_class_value(class) {
            let (setup, x) = self.hoist(x, "x");
            let same = self.is_class_value(&x, class, span);
            let c = self.type_test(x, t, false, span);
            let expr = block(setup, or(c.expr, same));
            return Cond { expr: TExpr { span, ..expr }, yes: c.no.clone(), no: c.no, known: None };
        }
        self.type_test(x, t, false, span)
    }

    /// The object at `p` is no `target`. When a base class that has no objects of its own then leaves
    /// only one class, it is that one.
    fn rule_out(&mut self, flow: &mut Flow, p: Path, ty: Ty, target: Ty) {
        let ty = flow.narrow.iter().find(|n| n.0 == p).map_or(ty, |n| n.1);
        let plain = match self.t.get(ty) {
            TyK::Optional(p) => p,
            _ => ty,
        };
        let &TyK::Nom(d, _) = self.t.kind_ref(plain) else { return };
        let Some(mut rest) = self.leaves(d) else { return };
        let not = Path { root: p.root, fields: p.fields.iter().copied().chain([NOT]).collect() };
        flow.narrow.push((not.clone(), target));
        for (at, t) in &flow.narrow {
            let &TyK::Nom(t, _) = self.t.kind_ref(*t) else { continue };
            if *at == not {
                rest.retain(|c| !self.d.is_a(*c, t));
            }
        }
        if let [one] = rest[..] {
            if self.d.ty(one).generics.is_empty() {
                let one = self.t.mk(TyK::Nom(one, Rc::from([])));
                let to = if plain == ty { one } else { self.t.optional(one) };
                flow.narrow.retain(|n| n.0 != p);
                flow.narrow.push((p, to));
            }
        }
    }

    /// `many`: one test of several, which may be impossible without being a mistake.
    pub(super) fn type_test(&mut self, x: TExpr, t: &'a Expr, many: bool, span: Span) -> Cond {
        let ty = self.concrete(x.ty);
        let fixed = |s: &mut Self, x: TExpr, k: bool| s.known_test(x, k, span);
        let later = self.t.open_var(ty).is_some() && self.put_off(ty, x.span);
        if later || matches!(self.t.kind_ref(ty), TyK::Error) {
            self.frame().ret.undecided |= later;
            let mut c = fixed(self, x, false);
            c.known = None;
            return c;
        }
        let (plain, optional) = match self.t.get(ty) {
            TyK::Optional(p) => (p, true),
            _ => (ty, false),
        };
        // An argument that is only ever none: the test must not make it an optional of the tested type.
        if optional && self.t.open_var(plain).is_some() && self.insts[self.cxr().inst.ix()].generic {
            return fixed(self, x, false);
        }
        // `shape is Circle` where Circle is a variant of its enum.
        if let &TyK::Nom(d, _) = self.t.kind_ref(plain) {
            let vname = match &t.kind {
                ExprKind::Name(n) => Some(n.clone()),
                ExprKind::Attr { name, .. } => Some(name.name.clone()),
                _ => None,
            };
            let v = vname.and_then(|n| self.d.ty(d).variants.iter().position(|v| v.is_named(&n)));
            if let Some(v) = v {
                let here = std::mem::take(self.flow());
                let test = |x: TExpr| binary(BinOp::Eq, TExpr::new(TK::EnumTag(x.boxed()), INT, span), int_lit(v as i128, span));
                let expr = if optional {
                    let (st, r) = self.temp("o", x);
                    block(vec![st], and(not(is_none(r.clone())), test(unwrap(r, plain, false))))
                } else {
                    test(x)
                };
                return Cond { expr, yes: here.clone(), no: here, known: None };
            }
        }
        let Some(target) = self.expr_type(t) else {
            self.err(t.span, "this is not a type", "ini bukan sebuah tipe");
            let mut c = fixed(self, x, false);
            c.known = None;
            return c;
        };
        self.test_for(x, target, many, span)
    }

    /// The test of `x`, whose type is known, for the type `target`.
    pub(super) fn test_for(&mut self, x: TExpr, target: Ty, many: bool, span: Span) -> Cond {
        let ty = self.concrete(x.ty);
        let (plain, optional) = match self.t.get(ty) {
            TyK::Optional(p) => (p, true),
            _ => (ty, false),
        };
        if let Some(c) = self.thing_test(&x, target, span) {
            return c;
        }
        if let Some(result) = self.outcome(ty) {
            if let Some(c) = self.outcome_test(&x, result, target, span) {
                return c;
            }
            if !many {
                self.never_true(ty, target, span);
            }
            return self.known_test(x, false, span);
        }
        let path = self.test_path(&x);
        let fixed = |s: &mut Self, x: TExpr, k: bool| s.known_test(x, k, span);
        let narrow = |s: &mut Self, to: Ty| {
            let no = s.cxr().flow.clone();
            if let Some(p) = path.clone() {
                s.set_narrow(p, to);
            }
            (std::mem::take(s.flow()), no)
        };
        if self.is_class(plain) && self.is_class(target) {
            if self.upcast_path(plain, target).is_some() {
                if !optional {
                    return fixed(self, x, true);
                }
                let (yes, no) = narrow(self, plain);
                return Cond { expr: not(is_none(x)), yes, no, known: None };
            }
            let across = self.sideways(plain, target);
            let target = across.unwrap_or(target);
            if across.is_none() && self.upcast_path(target, plain).is_none() {
                if !many {
                    self.never_true(plain, target, span);
                }
                return fixed(self, x, false);
            }
            let (yes, mut no) = narrow(self, target);
            if let Some(p) = path {
                self.rule_out(&mut no, p, ty, target);
            }
            if self.t.has_vars(target) {
                self.open_tests.insert(target);
            }
            let test = |x: TExpr| TExpr::new(TK::IsInstance(x.boxed(), target), BOOL, span);
            let expr = if !optional {
                test(x)
            } else if x.is_simple() {
                and(not(is_none(x.clone())), test(unwrap(x, plain, false)))
            } else {
                let (st, r) = self.temp("o", x);
                block(vec![st], and(not(is_none(r.clone())), test(unwrap(r, plain, false))))
            };
            return Cond { expr, yes, no, known: None };
        }
        let same = self.same_kind(plain, target);
        if optional && same {
            // Behind `if x is none: return` the answer is known, and only one branch is compiled.
            let known = path.as_ref().and_then(|p| self.cxr().flow.narrow.iter().find(|n| n.0 == *p)).map(|n| n.1);
            if known.is_some_and(|t| !matches!(self.t.kind_ref(t), TyK::Optional(_))) {
                return fixed(self, x, true);
            }
            let (yes, no) = narrow(self, plain);
            return Cond { expr: not(is_none(x)), yes, no, known: None };
        }
        if !same && !many {
            self.never_true(plain, target, span);
        }
        fixed(self, x, same)
    }

    /// Every value of the type `plain`, which is no class, is a `target`.
    pub(super) fn same_kind(&mut self, plain: Ty, target: Ty) -> bool {
        let mark = self.t.mark();
        let same = match (self.t.get(plain), self.t.get(target)) {
            // `x is list` matches every list.
            (TyK::Tuple(_), TyK::Tuple(b)) if b.is_empty() => true,
            (TyK::Nom(..), TyK::Tuple(b)) if b.is_empty() => self.long_tuple(plain).is_some(),
            // `isinstance(settings, dict)`
            (TyK::Nom(..), TyK::Dict(..) | TyK::List(_)) => self.container_in(plain).is_some_and(|t| self.t.unify(t, target)),
            _ => self.t.unify(plain, target),
        };
        if !same {
            self.t.rollback(mark);
        }
        same
    }

    /// A test of `x` whose answer is known to the compiler.
    pub(super) fn known_test(&mut self, x: TExpr, known: bool, span: Span) -> Cond {
        let here = std::mem::take(self.flow());
        let answer = boolean(known, span);
        let expr = if x.is_simple() { answer } else { block(vec![TStmt { kind: TS::Expr(x), span }], answer) };
        Cond { expr, yes: here.clone(), no: here, known: Some(known) }
    }

    /// The function is compiled only once, so its variables have one type.
    fn has_one_form(&self) -> bool {
        let inst = &self.insts[self.cxr().inst.ix()];
        let fixed = match &inst.kind {
            InstKind::Fn(f) => self.d.func(*f).nested.is_none(),
            _ => true,
        };
        fixed && !inst.generic && inst.self_ty.is_none_or(|t| !matches!(self.t.kind_ref(t), TyK::Nom(_, args) if !args.is_empty()))
    }

    /// A test for a declared type that cannot succeed is a mistake, unless the function is
    /// compiled for several types and the test chooses between them.
    fn never_true(&mut self, ty: Ty, target: Ty, span: Span) {
        let declared = matches!(self.t.kind_ref(target), TyK::Nom(..));
        if !self.has_one_form() || !declared || self.t.has_vars(ty) || self.t.has_error(ty) || self.t.has_error(target) {
            return;
        }
        let (a, b) = (self.show(ty), self.show(target));
        self.diag(Diag::warning(
            span,
            format!("this test is never true: a `{a}` cannot be a `{b}`"),
            format!("uji ini tidak pernah benar: `{a}` tidak mungkin berupa `{b}`"),
        ));
    }

    /// Reads an expression such as `int` or `Stack[int]` as a type.
    pub fn expr_type(&mut self, e: &Expr) -> Option<Ty> {
        if matches!(&e.kind, ExprKind::Name(n) if &**n == "tuple") {
            return Some(self.t.tuple(vec![]));
        }
        if matches!(e.kind, ExprKind::Str(_) | ExprKind::None) {
            return None;
        }
        let te = crate::annotations::as_type(e)?;
        Some(self.lower_type(&te))
    }

    /// `cells or []` where `cells` is a set or dict: the type of the empty value that stands for `[]`.
    fn other_empty(&mut self, e: &Expr, ty: Ty) -> Option<Ty> {
        let ty = match self.t.get(ty) {
            TyK::Optional(t) => t,
            _ => ty,
        };
        let fits = match (&e.kind, self.t.get(ty)) {
            (ExprKind::List(xs) | ExprKind::Tuple(xs), TyK::Set(_) | TyK::Dict(..)) => xs.is_empty(),
            (ExprKind::Tuple(xs), TyK::List(_)) => xs.is_empty(),
            (ExprKind::Dict(xs), TyK::Set(_) | TyK::List(_)) => xs.is_empty(),
            _ => false,
        };
        fits.then_some(ty)
    }

    /// `a and b` / `a or b` as a value.
    fn and_or(&mut self, e: &'a Expr, a: &'a Expr, b: &'a Expr, is_and: bool, want: Option<Ty>) -> TExpr {
        let span = e.span;
        if let (false, ExprKind::And(p, x)) = (is_and, &a.kind) {
            // `x is None and "nothing" or x.name` in an instance where `x` is none.
            let counts = matches!(&x.kind, ExprKind::Str(s) if !s.is_empty()) || matches!(x.kind, ExprKind::Int(n) if n != 0);
            if counts && matches!(&p.kind, ExprKind::Compare(_, rest) if matches!(rest[..], [(CmpOp::Is, _)])) {
                let (start, errors) = (self.cxr().flow.clone(), self.cxr().diags.len());
                let known = self.cond(p).known;
                self.cx().flow = start;
                if known == Some(true) {
                    return self.expr(x, want);
                }
                self.cx().diags.truncate(errors);
            }
            // `n > 3 and "big" or "small"` is `"big" if n > 3 and "big" else "small"`.
            if matches!(x.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Name(_)) {
                return self.cond_expr(a, x, b, want, None, span);
            }
        }
        let as_text = std::mem::take(&mut self.cx().as_text) == Some(span);
        // A declared bool, and `any(a and b for ...)`, which asks only for the truth.
        let only_truth = self.truths.contains(&span) || want.is_some_and(|w| *self.t.kind_ref(w) == TyK::Bool && !self.is_inferred(w));
        if !is_and && !only_truth && !(surely_bool(a) && surely_bool(b)) {
            if let Some(x) = self.either(a, b, want, as_text, span) {
                return x;
            }
        }
        // Two operands of the same type that is not bool give one of the operands.
        let start = self.cxr().flow.clone();
        let errors = self.cxr().diags.len();
        let first = self.cond(a);
        if first.known == Some(false) {
            // `env or {}` in an instance where `env` is none.
            self.cx().flow = start.clone();
            let x = self.expr(a, None);
            if *self.t.kind_ref(x.ty) == TyK::NoneT {
                self.cx().diags.truncate(errors);
                if is_and {
                    return x;
                }
                let y = self.expr(b, want);
                return after(x, y);
            }
        }
        if first.known == Some(is_and) && !only_truth && !self.cxr().env.is_std {
            // `x is not None and x.name` in an instance where `x` is never none.
            self.cx().flow = if is_and { first.yes } else { first.no };
            let y = self.expr(b, want);
            return if first.expr.is_literal() { y } else { block(vec![TStmt { kind: TS::Expr(first.expr), span }], y) };
        }
        if first.known.is_some() || !as_text && (only_truth || surely_bool(a) && surely_bool(b)) {
            self.cx().flow = start;
            self.cx().diags.truncate(errors);
            let c = self.cond(e);
            self.cx().flow = c.yes.join(c.no);
            return c.expr;
        }
        self.cx().flow = start.clone();
        self.cx().diags.truncate(errors);
        let x = self.expr(a, want);
        let tx = self.concrete(x.ty);
        // `print(n > 3 and "big")` shows what Python shows.
        let shown = as_text && *self.t.kind_ref(tx) == TyK::Bool;
        let as_bool = |s: &mut Self| {
            s.cx().flow = start.clone();
            s.cx().diags.truncate(errors);
            let c = s.cond(e);
            s.cx().flow = c.yes.join(c.no);
            c.expr
        };
        if matches!(self.t.kind_ref(tx), TyK::Bool) && self.cxr().env.is_std && !shown {
            return as_bool(self);
        }
        if matches!(self.t.kind_ref(tx), TyK::Error | TyK::NoneT) && !shown {
            let unknown = matches!(self.t.kind_ref(tx), TyK::Error);
            self.cx().flow = start;
            self.cx().diags.truncate(errors);
            let c = self.cond(e);
            self.cx().flow = c.yes.join(c.no);
            return if unknown { TExpr::error(span) } else { c.expr };
        }
        let before = std::mem::take(self.flow());
        self.cx().flow = if is_and { first.yes } else { first.no };
        let y = match self.other_empty(b, tx).filter(|_| !is_and) {
            Some(ty) => self.empty_container(ty, b.span),
            None => self.expr(b, want),
        };
        let after = std::mem::take(self.flow());
        self.cx().flow = after.join(before);
        if matches!(x.kind, TK::Unwrap(..)) && self.always_true(tx) {
            // Known not to be none.
            return if is_and { y } else { x };
        }
        let ty = self.concrete(y.ty);
        if self.t.has_error(y.ty) {
            // Reported already, or not known in this round: a bool would fix the wrong type.
            return TExpr::error(span);
        }
        // `name and len(name) > 3` is only true or false: an empty name counts as false. But `text or True` gives the text.
        let plain = is_and || self.cxr().env.is_std || matches!(self.t.kind_ref(tx), TyK::Bool | TyK::Unit);
        if matches!(self.t.kind_ref(ty), TyK::Bool) && (!as_text && plain || shown) {
            let (x, y) = (self.truthy(x), self.truthy(y));
            return TExpr { span, ..if is_and { and(x, y) } else { or(x, y) } };
        }
        let gives_none = matches!(self.t.kind_ref(ty), TyK::Unit | TyK::NoneT) && self.lenient();
        if *self.t.kind_ref(tx) == TyK::Bool && matches!(self.t.kind_ref(ty), TyK::Unit | TyK::Never | TyK::NoneT) && !gives_none && !as_text {
            // `ready or stop()`
            return as_bool(self);
        }
        // `ready and start()` is false or none.
        let (y, ty) = match self.t.get(ty) {
            TyK::Unit if gives_none && *self.t.kind_ref(tx) == TyK::Bool => {
                (block(vec![TStmt { kind: TS::Expr(y), span }], TExpr::new(TK::None, NONE_T, span)), NONE_T)
            }
            _ => (y, ty),
        };
        if *self.t.kind_ref(tx) == TyK::Unit {
            // `print(x) or y`: a call without a result gives none.
            return if is_and { x } else { block(vec![TStmt { kind: TS::Expr(x), span }], y) };
        }
        // `shape or Shape.RED`: the result is never none.
        let inner = match (is_and, self.t.get(tx)) {
            (false, TyK::Optional(t)) if !matches!(self.t.kind_ref(ty), TyK::Optional(_) | TyK::NoneT | TyK::Unit) => Some(t),
            _ => None,
        };
        let y = self.function_beside(y, inner.unwrap_or(x.ty));
        if let Some((t, common)) = inner.and_then(|t| Some((t, self.join_operands(t, y.ty, want, as_text, span)?))) {
            let y = self.coerce(y, common, &Why::Value);
            let (st, r) = self.temp("v", x);
            let v = self.coerce(unwrap(r.clone(), t, false), common, &Why::Value);
            let test = self.truthy(r);
            return block(vec![st], TExpr::new(TK::Cond(test.boxed(), v.boxed(), y.boxed()), common, span));
        }
        let common = self.join_values(x.ty, y.ty, want, as_text, span);
        if as_text && common.is_none() {
            // `print(count or "none")`
            let (st, r) = self.temp("v", x);
            let test = self.truthy(r.clone());
            let (r, y) = (self.to_str(r), self.to_str(y));
            let (then, other) = if is_and { (y, r) } else { (r, y) };
            return block(vec![st], TExpr::new(TK::Cond(test.boxed(), then.boxed(), other.boxed()), STR, span));
        }
        let Some(common) = common else {
            let known = [x.ty, y.ty].iter().all(|t| !matches!(self.t.kind_ref(*t), TyK::Unit | TyK::Never) && !self.t.has_vars(*t));
            if known && want.is_none_or(|w| *self.t.kind_ref(w) != TyK::Bool) && !self.cxr().env.is_std {
                let (word, a, b) = (if is_and { "and" } else { "or" }, self.show(x.ty), self.show(y.ty));
                self.diag(Diag::warning(
                    span,
                    format!("this `{word}` gives only true or false, not one of the values: `{a}` and `{b}` do not go together"),
                    format!("`{word}` ini hanya menghasilkan true atau false, bukan salah satu nilainya: `{a}` dan `{b}` tidak cocok"),
                ));
            }
            let (x, y) = (self.truthy(x), self.truthy(y));
            return TExpr { span, ..if is_and { and(x, y) } else { or(x, y) } };
        };
        let y = self.coerce(y, common, &Why::Value);
        // `name or None` is none for an empty text, but `some("")` counts as true.
        let wrapped = matches!(self.t.kind_ref(common), TyK::Optional(_)) && !matches!(self.t.kind_ref(tx), TyK::Optional(_) | TyK::NoneT);
        let x = if wrapped { x } else { self.coerce(x, common, &Why::Value) };
        let (st, r) = self.temp("v", x);
        let test = self.truthy(r.clone());
        let r = if wrapped { self.coerce(r, common, &Why::Value) } else { r };
        let (then, other) = if is_and { (y, r) } else { (r, y) };
        block(vec![st], TExpr::new(TK::Cond(test.boxed(), then.boxed(), other.boxed()), common, span))
    }

    /// The type of `a or b`. `as_text`: only the text of the result counts, so nothing has to go together.
    pub(super) fn join_operands(&mut self, a: Ty, b: Ty, want: Option<Ty>, as_text: bool, span: Span) -> Option<Ty> {
        if let Some(w) = want.filter(|w| self.is_json(*w) && self.can_be_any(a) && self.can_be_any(b)) {
            return Some(w);
        }
        // A declared type stays strict.
        let open = want.is_none_or(|w| self.t.has_vars(w) || self.is_inferred(w));
        if let Some(t) = self.join_types(a, b) {
            return Some(t);
        }
        if as_text || !open || self.cxr().env.is_std {
            return None;
        }
        let found = self.mixed(a, b, span);
        // Without a `Json` this is a bool, which is no error, but not what Python gives.
        self.mix_anyway |= !self.strict && found.is_none() && self.can_be_any(a) && self.can_be_any(b);
        found
    }

    /// `result`: name of the function whose result this is, while its return type is unknown.
    fn cond_expr(
        &mut self,
        cond: &'a Expr,
        then: &'a Expr,
        other: &'a Expr,
        want: Option<Ty>,
        result: Option<Name>,
        span: Span,
    ) -> TExpr {
        let as_text = std::mem::take(&mut self.cx().as_text) == Some(span);
        let collecting = std::mem::take(&mut self.cx().collecting) == Some(span);
        let c = self.cond(cond);
        if let Some(k) = c.known {
            self.cx().flow = if k { c.yes } else { c.no };
            let v = if k { then } else { other };
            self.cx().as_text = as_text.then_some(v.span);
            self.cx().collecting = collecting.then_some(v.span);
            let v = self.expr(v, want);
            return if c.expr.is_literal() { v } else { block(vec![TStmt { kind: TS::Expr(c.expr), span }], v) };
        }
        // `1 if n == 0 else n * f(n - 1)`: the branch without a call gives the type of the other.
        let recursive = |e: &Expr| result.as_ref().is_some_and(|n| scan::calls_name(e, n));
        let (first, second) = (recursive(then), recursive(other));
        if first && !second {
            let snap = self.snapshot();
            let (n, flow) = (self.cxr().diags.len(), self.cxr().flow.clone());
            self.cx().flow = c.no.clone();
            let ty = self.expr(other, None).ty;
            let ty = self.settle(ty);
            self.rollback(&snap);
            self.cx().flow = flow;
            self.cx().diags.truncate(n);
            if !self.t.has_vars(ty) {
                self.result_type(ty);
            }
        }
        self.cx().flow = c.yes;
        self.cx().as_text = as_text.then_some(then.span);
        self.cx().collecting = collecting.then_some(then.span);
        let x = self.expr(then, want);
        if second && !first {
            self.result_type(x.ty);
        }
        let after = std::mem::take(self.flow());
        self.cx().flow = c.no;
        // `"a" if n > 0 else "b" if n < 0 else None`: the branches of the second one decide for themselves.
        let several = matches!(other.kind, ExprKind::Cond { .. } | ExprKind::And(..) | ExprKind::Or(..)) && !matches!(self.kind(x.ty), TyK::Func(..));
        let hint = want.or(Some(x.ty).filter(|_| !several));
        if second {
            self.cx().result = result;
        }
        self.cx().as_text = as_text.then_some(other.span);
        self.cx().collecting = collecting.then_some(other.span);
        let y = self.expr(other, hint);
        self.cx().as_text = None;
        self.cx().collecting = None;
        // `seen.update(new if new else [0])`
        let (x, y) = match want.filter(|_| collecting) {
            Some(w) if matches!(self.t.kind_ref(w), TyK::Dict(..)) => {
                let (x, y) = (self.as_dict(x, true), self.as_dict(y, true));
                (self.wider_values(x, w), self.wider_values(y, w))
            }
            Some(w) => (self.collected(x, w), self.collected(y, w)),
            None => (x, y),
        };
        let after2 = std::mem::take(self.flow());
        self.cx().flow = after.join(after2);
        // `getattr(x, "size", 0)` where `x` has no `size`
        let (x, y) = match (self.is_mistake(&x), self.is_mistake(&y)) {
            (true, false) if y.ty != UNIT => (self.mistake_as(x, y.ty), y),
            (false, true) if x.ty != UNIT => {
                let y = self.mistake_as(y, x.ty);
                (x, y)
            }
            _ => (x, y),
        };
        let units = [x.ty, y.ty].map(|t| matches!(self.t.kind_ref(t), TyK::Unit | TyK::Never));
        if units == [true, true] {
            return TExpr::new(TK::Cond(c.expr.boxed(), x.boxed(), y.boxed()), UNIT, span);
        }
        // `show() if on else none`
        let (tx, ty) = (x.ty, y.ty);
        let (x, y) = (self.function_beside(x, ty), self.function_beside(y, tx));
        // `print(u) if u > 1 else None`: a call without a result gives none.
        let calls = [x.ty, y.ty].map(|t| *self.t.kind_ref(t) == TyK::Unit);
        let nones = [x.ty, y.ty].map(|t| *self.t.kind_ref(t) == TyK::NoneT);
        let run = |x: TExpr| vec![TStmt { kind: TS::Expr(x), span }];
        if nones != [false, false] && calls != [false, false] {
            let [x, y] = [x, y].map(|v| if v.ty == UNIT { v } else { block(run(v), TExpr::new(TK::Zero, UNIT, span)) });
            return TExpr::new(TK::Cond(c.expr.boxed(), x.boxed(), y.boxed()), UNIT, span);
        }
        let (x, y) = (self.branch_value(x, ty), self.branch_value(y, tx));
        let known = want.filter(|w| !self.t.has_vars(*w) && *self.t.kind_ref(*w) != TyK::Unit);
        // A function with `return None` has the result `T?`, and only `T` is inferred.
        let place = known.map(|w| if let &TyK::Optional(t) = self.t.kind_ref(w) { t } else { w });
        let fits = |t: Ty, w: Ty, inner: Ty| [w, inner].iter().any(|w| self.t.shallow(t) == self.t.shallow(*w)) || w != inner && *self.t.kind_ref(t) == TyK::NoneT;
        let common = match known {
            Some(w) if self.is_json(w) => Some(w),
            // The place that expects it may still become wider.
            Some(w) if place.is_some_and(|i| [x.ty, y.ty].iter().any(|t| !fits(*t, w, i)) && (self.is_inferred(w) || self.is_inferred(i))) => {
                Some(self.join_types(x.ty, y.ty).or_else(|| self.mixed(x.ty, y.ty, span)).unwrap_or(w))
            }
            // `row[i] = row[i] / 2 if ok else 0`: the caller may have to give a list of floats.
            Some(w) if w == INT && [x.ty, y.ty].iter().any(|t| self.t.shallow(*t) == FLOAT) => self.join_types(x.ty, y.ty),
            Some(w) => Some(w),
            None => self.join_types(x.ty, y.ty),
        };
        // `print(x if x > 0 else "none")`
        let number = |s: &Self, t: Ty| matches!(s.t.kind_ref(t), TyK::Float(_)) as u8;
        if as_text && units == [false, false] && (common.is_none() || number(self, x.ty) != number(self, y.ty)) {
            let (x, y) = (self.to_str(x), self.to_str(y));
            return TExpr::new(TK::Cond(c.expr.boxed(), x.boxed(), y.boxed()), STR, span);
        }
        let common = common.or_else(|| self.mixed(x.ty, y.ty, span));
        let Some(ty) = common else {
            let (a, b) = (self.show(x.ty), self.show(y.ty));
            self.err(
                span,
                format!("the two branches have different types: `{a}` and `{b}`"),
                format!("kedua cabang berbeda tipe: `{a}` dan `{b}`"),
            );
            return TExpr::error(span);
        };
        self.note_number(then.span, x.ty, ty);
        self.note_number(other.span, y.ty, ty);
        let x = self.coerce(x, ty, &Why::Value);
        let y = self.coerce(y, ty, &Why::Value);
        TExpr::new(TK::Cond(c.expr.boxed(), x.boxed(), y.boxed()), ty, span)
    }

    /// Fixes the unknown return type of the current function.
    fn result_type(&mut self, ty: Ty) {
        let ret = self.frame().ret.ty;
        if !matches!(self.t.kind_ref(ty), TyK::NoneT | TyK::Unit | TyK::Never | TyK::Error | TyK::Optional(_)) && self.t.open_var(ret).is_some() {
            self.t.unify(ret, ty);
        }
    }

    fn coalesce(&mut self, a: &'a Expr, b: &'a Expr, want: Option<Ty>, span: Span) -> TExpr {
        let x = self.expr_wide(a);
        let x = self.require_value(x);
        let t = match self.kind(x.ty) {
            TyK::Optional(t) => t,
            TyK::NoneT => {
                let y = self.value(b, want);
                return after(x, y);
            }
            _ => {
                // Never none; the default is still checked.
                let flow = self.cxr().flow.clone();
                let ty = x.ty;
                self.expr_to(b, ty, &Why::Value);
                self.cx().flow = flow;
                return x;
            }
        };
        let (st, r) = self.temp("v", x);
        let before = self.cxr().flow.clone();
        let y = self.value(b, Some(t));
        let after = std::mem::take(self.flow());
        self.cx().flow = after.join(before);
        let ty = match self.join_types(t, y.ty) {
            Some(j) => j,
            None => {
                let (a, b) = (self.show(t), self.show(y.ty));
                self.err(
                    y.span,
                    format!("the default must be `{a}`, not `{b}`"),
                    format!("nilai bawaan harus `{a}`, bukan `{b}`"),
                );
                return TExpr::error(span);
            }
        };
        let y = self.coerce(y, ty, &Why::Value);
        let v = self.coerce(unwrap(r.clone(), t, false), ty, &Why::Value);
        block(vec![st], TExpr::new(TK::Cond(is_none(r).boxed(), y.boxed(), v.boxed()), ty, span))
    }

    // ------------------------------------------------------ enum variants

    /// Some enum visible here has a variant of this name.
    pub fn any_variant(&self, name: &str) -> bool {
        !self.enums_with(name).is_empty()
    }

    fn enums_with(&self, name: &str) -> Vec<(DeclId, usize)> {
        let m = self.cxr().env.module;
        let mut out: Vec<(DeclId, usize)> = vec![];
        for e in self.d.scopes[m.0 as usize].values().chain(self.d.scopes[0].values()) {
            let Some(d) = e.ty else { continue };
            if let Some(v) = self.d.ty(d).variants.iter().position(|v| v.is_named(name)) {
                if !out.contains(&(d, v)) {
                    out.push((d, v));
                }
            }
        }
        // Inside an enum its own variants are visible too.
        out.sort();
        out
    }

    pub fn variant_by_name(&mut self, name: &str, want: Option<Ty>, span: Span) -> Option<(Ty, usize)> {
        let found = self.enums_with(name);
        let chosen = match found.as_slice() {
            [] => return None,
            [one] => *one,
            many => {
                let wanted = want.and_then(|w| self.expected(w, |k| if let TyK::Nom(d, _) = k { Some(d) } else { None }));
                match many.iter().find(|f| Some(f.0) == wanted) {
                    Some(f) => *f,
                    None => {
                        let names: Vec<String> =
                            many.iter().map(|f| format!("`{}.{name}`", self.d.ty(f.0).name)).collect();
                        let list = names.join(", ");
                        self.err(
                            span,
                            format!("`{name}` is ambiguous: write {list}"),
                            format!("`{name}` ambigu: tulis {list}"),
                        );
                        many[0]
                    }
                }
            }
        };
        Some((self.open_type(chosen.0, want, span), chosen.1))
    }

    /// A variant without arguments: a value, or a constructor function if it has a payload.
    fn variant_value(&mut self, e: &'a Expr, ty: Ty, v: usize, want: Option<Ty>) -> TExpr {
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return TExpr::error(e.span) };
        if self.d.ty(d).variants[v].fields.is_empty() {
            return TExpr::new(TK::EnumLit(v as u32, vec![]), ty, e.span);
        }
        self.lambda(LamSrc::Name(e), want, e.span)
    }
}

/// `step(3)` in a method of a class with a method `step`.
pub(super) fn needs_self(d: Diag, name: &str, call: bool) -> Diag {
    let args = if call { "(...)" } else { "" };
    d.help(
        format!("methods and fields of the class need `self.`: write `self.{name}{args}`"),
        format!("metode dan atribut kelas memerlukan `diri.`: tulis `diri.{name}{args}`"),
    )
}

/// What to write instead of functions that need the program text or its names at run time.
fn python_only(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "getattr" | "setattr" | "hasattr" | "delattr" => (
            "the names of fields are fixed when the program is compiled: write `obj.name`, or keep the values in a dict: `values[name]`",
            "nama atribut ditetapkan saat program dikompilasi: tulis `obj.nama`, atau simpan nilainya di kamus: `nilai[nama]`",
        ),
        "eval" | "exec" | "compile" => (
            "the program is compiled before it runs, so text cannot become code: for a number write `float(text)`, for a choice use a dict of functions: `{\"+\": lambda a, b: a + b}`",
            "program dikompilasi sebelum berjalan, jadi teks tidak bisa menjadi kode: untuk angka tulis `float(teks)`, untuk pilihan pakai kamus fungsi: `{\"+\": lambda a, b: a + b}`",
        ),
        "globals" | "locals" | "vars" | "dir" => (
            "the names of variables are gone when the program runs: keep the values in a dict: `values = {\"a\": 1}`",
            "nama variabel tidak ada lagi saat program berjalan: simpan nilainya di kamus: `nilai = {\"a\": 1}`",
        ),
        "issubclass" => (
            "classes are not values: ask for an object with `isinstance(obj, Shape)`",
            "kelas bukan nilai: periksa objeknya dengan `isinstance(obj, Bentuk)`",
        ),
        _ => return None,
    })
}
