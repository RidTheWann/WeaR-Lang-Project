//! Decorators that are written with and without arguments, `@debug` and `@debug(prefix="> ")`:
//!
//! ```text
//! def debug(fn=None, *, prefix=""):              def debug(*, prefix=""):
//!     def deco(f): ...                       =>      def deco(f): ...
//!     return deco(fn) if fn else deco                return deco
//! ```
//!
//! `@debug` is `@debug()` then. A decorator that calls itself, as in
//! `if fn is None: return lambda f: debug(f, prefix=prefix)`, becomes a function around one that always gets `fn`.

use super::*;

/// The decorator as a function that takes only the options, unless it is another kind of function.
pub(super) fn with_options(def: &FuncDef) -> Option<FuncDef> {
    let func = def.params.first().filter(|p| !p.star && !p.rest && matches!(p.default, Some(Expr { kind: ExprKind::None, .. })))?;
    let func = &func.name.name;
    let (given, missing) = (known_body(&def.body, func, true), known_body(&def.body, func, false));
    let mut own = def.clone();
    own.params.remove(0);
    let last = returned_expr(&missing)?;
    if let (ExprKind::Name(deco), ExprKind::Call { callee, args }) = (&last.kind, &returned_expr(&given)?.kind) {
        let same = is_name(callee, deco) && matches!(&args[..], [Arg { name: None, value }] if is_name(value, func));
        if !same || scan::free_names(&own.params, &missing).contains(func) {
            return None;
        }
        own.body = missing.into();
        return Some(own);
    }
    if !calls_itself(last, def, &missing) {
        return None;
    }
    let at = def.name.span;
    let inner = ident(format!("{MARK}{}", def.name.name), at);
    let mut body = given;
    let changed: Vec<Ident> = {
        let locals = scan::plain_locals(&body, &[], false);
        own.params.iter().filter(|p| locals.contains_key(&p.name.name)).map(|p| p.name.clone()).collect()
    };
    if !changed.is_empty() {
        body.insert(0, stmt(StmtKind::Nonlocal(changed), at));
    }
    let mut run = def.clone();
    (run.params, run.decorators, run.body) = (vec![Param { default: None, ..def.params[0].clone() }], vec![], body.into());
    (run.name, run.export, run.doc) = (inner.clone(), false, None);
    own.ret = None;
    own.body = vec![stmt(StmtKind::Func(Rc::new(run)), at), stmt(StmtKind::Return(Some(name(&inner.name, at))), at)].into();
    Some(own)
}

/// Begins the name of the function inside that Python does not have.
const MARK: &str = ".";

/// The function inside is not part of the name that the program sees.
pub(super) fn is_inner(f: &FuncDef) -> bool {
    f.name.name.starts_with(MARK)
}

/// `@debug` as `@debug()`; none if the function itself is given as an argument.
pub(super) fn with_call(d: &Decorator) -> Option<Decorator> {
    match &d.expr.kind {
        ExprKind::Call { args, .. } => args.iter().all(|a| a.name.is_some()).then(|| d.clone()),
        _ => Some(Decorator { expr: call(d.expr.clone(), vec![], d.span), span: d.span }),
    }
}

fn is_name(e: &Expr, n: &str) -> bool {
    matches!(&e.kind, ExprKind::Name(m) if **m == *n)
}

/// The body if `func` is a function (`has`) or none.
fn known_body(b: &Block, func: &str, has: bool) -> Block {
    let mut out = vec![];
    for s in b {
        match &s.kind {
            StmtKind::If { branches, orelse } if branches.iter().all(|(c, _)| decided(c, func, has).is_some()) => {
                let taken = branches.iter().find(|(c, _)| decided(c, func, has) == Some(true)).map(|(_, b)| b).or(orelse.as_ref());
                out.extend(taken.into_iter().flat_map(|b| known_body(b, func, has)));
            }
            StmtKind::Return(Some(e)) => out.push(stmt(StmtKind::Return(Some(known_value(e, func, has).clone())), s.span)),
            _ => out.push(s.clone()),
        }
        if matches!(out.last().map(|s| &s.kind), Some(StmtKind::Return(_) | StmtKind::Raise(..))) {
            break;
        }
    }
    out
}

fn known_value<'e>(e: &'e Expr, func: &str, has: bool) -> &'e Expr {
    match &e.kind {
        ExprKind::Cond { cond, then, other } => match decided(cond, func, has) {
            Some(true) => known_value(then, func, has),
            Some(false) => known_value(other, func, has),
            None => e,
        },
        _ => e,
    }
}

/// What a condition is if `func` is a function (`has`) or none.
fn decided(cond: &Expr, func: &str, has: bool) -> Option<bool> {
    match &cond.kind {
        ExprKind::Name(_) => is_name(cond, func).then_some(has),
        ExprKind::Not(c) => decided(c, func, has).map(|c| !c),
        ExprKind::And(a, b) => match (decided(a, func, has), decided(b, func, has)) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (a, b) => a.zip(b).map(|_| true),
        },
        ExprKind::Or(a, b) => match (decided(a, func, has), decided(b, func, has)) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (a, b) => a.zip(b).map(|_| false),
        },
        ExprKind::Compare(a, rest) => match &rest[..] {
            [(op, Expr { kind: ExprKind::None, .. })] if is_name(a, func) => match op {
                CmpOp::Is | CmpOp::Eq => Some(!has),
                CmpOp::IsNot | CmpOp::Ne => Some(has),
                _ => None,
            },
            _ => None,
        },
        ExprKind::Call { callee, args } => (is_name(callee, "callable") && matches!(&args[..], [a] if is_name(&a.value, func))).then_some(has),
        _ => None,
    }
}

fn returned_expr(b: &Block) -> Option<&Expr> {
    match &b.last()?.kind {
        StmtKind::Return(e) => e.as_ref(),
        _ => None,
    }
}

/// `lambda f: debug(f, prefix=prefix)`, `partial(debug, prefix=prefix)` or a local function that does the same:
/// all options are handed on.
fn calls_itself(e: &Expr, def: &FuncDef, body: &Block) -> bool {
    let options = &def.params[1..];
    let hands_on = |args: &[Arg]| {
        args.len() == options.len()
            && args.iter().zip(options).all(|(a, p)| match &a.name {
                None => !p.named && is_name(&a.value, &p.name.name),
                Some(n) => options.iter().any(|p| p.name.name == n.name) && is_name(&a.value, &n.name),
            })
    };
    let call_for = |params: &[Param], e: &Expr| match (params, &e.kind) {
        ([p], ExprKind::Call { callee, args }) => {
            is_name(callee, &def.name.name) && args.first().is_some_and(|a| a.name.is_none() && is_name(&a.value, &p.name.name)) && hands_on(&args[1..])
        }
        _ => false,
    };
    match &e.kind {
        ExprKind::Lambda { params, body: LambdaBody::Expr(e) } => body.len() == 1 && call_for(params, e),
        ExprKind::Call { callee, args } => {
            let partial = match &callee.kind {
                ExprKind::Name(n) => &**n == "partial",
                ExprKind::Attr { obj, name, .. } => is_name(obj, "functools") && &*name.name == "partial",
                _ => false,
            };
            body.len() == 1 && partial && args.first().is_some_and(|a| is_name(&a.value, &def.name.name)) && hands_on(&args[1..])
        }
        ExprKind::Name(n) => match &body[..] {
            [Stmt { kind: StmtKind::Func(f), .. }, _] => match &f.body[..] {
                [Stmt { kind: StmtKind::Return(Some(e)), .. }] => f.name.name == *n && call_for(&f.params, e),
                _ => false,
            },
            _ => false,
        },
        _ => false,
    }
}
