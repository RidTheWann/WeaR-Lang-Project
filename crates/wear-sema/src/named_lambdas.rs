//! `swap = lambda a, b=0: (b, a)`: a lambda in a variable that is never assigned again is a function with a name. As such it
//! has a version for every combination of types that it is called with, default values, and arguments by name:
//!
//! ```text
//! swap = lambda a, b=0: (b, a)     =>     @called("<lambda>")
//!                                         def swap(a, b=0): return (b, a)
//! ```
//!
//! The name of a `def` is known in its block only, so nothing outside the block may use it.

use crate::decorate::{call, name, stmt};
use crate::scan::{self, each_child, Name};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;

/// What `__name__` of a lambda is.
pub const LAMBDA: &str = "<lambda>";

pub fn module(b: &mut Block) {
    let mut shared = HashSet::new();
    b.iter().for_each(|s| globals(s, &mut shared));
    let mut times = HashMap::new();
    assigned(b, false, &mut times);
    shared.iter().for_each(|n| *times.entry(n.clone()).or_insert(0) += 2);
    block(b, &Scope { times, uses: uses(b), shared: &shared });
}

/// The top level, or the body of a function.
struct Scope<'s> {
    /// How often each name gets a value.
    times: HashMap<Name, u32>,
    /// How often each name is mentioned.
    uses: HashMap<Name, u32>,
    /// Names that some function of the module declares as `global` or `nonlocal`.
    shared: &'s HashSet<Name>,
}

fn block(b: &mut Block, scope: &Scope) {
    let mut here = None;
    for i in 0..b.len() {
        if let Some(own) = lambda_of(&b[i]).filter(|n| scope.times.get(n).is_none_or(|t| *t < 2)) {
            let here = here.get_or_insert_with(|| uses(b));
            if here.get(&own) == scope.uses.get(&own) {
                define(&mut b[i], own);
            }
        }
        match &mut b[i].kind {
            StmtKind::Func(f) => function(Rc::make_mut(f), scope.shared),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| function(Rc::make_mut(m), scope.shared)),
            _ => crate::decorate::blocks_mut(&mut b[i], &mut |b| block(b, scope)),
        }
    }
}

fn function(f: &mut FuncDef, shared: &HashSet<Name>) {
    if !has_lambda(&f.body) {
        return;
    }
    let mut times = HashMap::new();
    assigned(&f.body, true, &mut times);
    f.params.iter().map(|p| &p.name.name).chain(shared).for_each(|n| *times.entry(n.clone()).or_insert(0) += 2);
    let scope = Scope { times, uses: uses(&f.body), shared };
    block(&mut f.body, &scope);
}

/// Some statement in the block or in a function inside it puts a lambda in a variable.
fn has_lambda(b: &Block) -> bool {
    b.iter().any(|s| {
        let inner = match &s.kind {
            StmtKind::Func(f) => has_lambda(&f.body),
            StmtKind::Class(c) => c.methods.iter().any(|m| has_lambda(&m.body)),
            _ => false,
        };
        inner || lambda_of(s).is_some() || scan::child_blocks(s).into_iter().any(has_lambda)
    })
}

/// The name in `name = lambda ...: expression`.
fn lambda_of(s: &Stmt) -> Option<Name> {
    match &s.kind {
        StmtKind::Assign { targets, value: Expr { kind: ExprKind::Lambda { body: LambdaBody::Expr(_), .. }, .. } } => match &targets[..] {
            [Expr { kind: ExprKind::Name(n), .. }] => Some(n.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// `own = lambda ...` becomes `def own(...): return ...`
fn define(s: &mut Stmt, own: Name) {
    let span = s.span;
    let StmtKind::Assign { targets, value } = &mut s.kind else { return };
    let ExprKind::Lambda { params, body: LambdaBody::Expr(x) } = &mut value.kind else { return };
    let (at, x) = (targets[0].span, (**x).clone());
    let mark = call(name("called", at), vec![Expr { kind: ExprKind::Str(LAMBDA.into()), span: at }], at);
    let def = FuncDef {
        name: Ident { name: own, span: at },
        generics: vec![],
        params: std::mem::take(params),
        ret: None,
        body: vec![stmt(StmtKind::Return(Some(x.clone())), x.span)],
        export: false,
        decorators: vec![Decorator { expr: mark, span: at }],
        cls: None,
        is_async: false,
        doc: None,
        span,
    };
    s.kind = StmtKind::Func(Rc::new(def));
}

/// The mark that `define` gives to a function.
pub fn is_mark(d: &Decorator) -> bool {
    let ExprKind::Call { callee, args } = &d.expr.kind else { return false };
    matches!((&callee.kind, &args[..]), (ExprKind::Name(n), [Arg { value: Expr { kind: ExprKind::Str(s), .. }, .. }]) if &**n == "called" && &**s == LAMBDA)
}

/// Counts what the code gives a value. `inner`: functions inside belong to it, whose assignments may reach its variables.
fn assigned(b: &Block, inner: bool, out: &mut HashMap<Name, u32>) {
    for s in b {
        let mut found = vec![];
        match &s.kind {
            StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| scan::target_names(t, &mut found)),
            // The first value is no lambda.
            StmtKind::Decl { target, .. } | StmtKind::AugAssign { target, .. } | StmtKind::For { target, .. } | StmtKind::Del(target) => {
                scan::target_names(target, &mut found);
            }
            StmtKind::Func(f) => {
                found.push((f.name.name.clone(), f.name.span));
                if inner {
                    assigned(&f.body, inner, out);
                }
            }
            StmtKind::Class(c) => found.push((c.name.name.clone(), c.name.span)),
            StmtKind::Match { arms, .. } => {
                let mut names = vec![];
                arms.iter().flat_map(|a| &a.patterns).for_each(|p| scan::pattern_names(p, &mut names));
                found.extend(names.into_iter().map(|n| (n, s.span)));
            }
            StmtKind::Try { handlers, .. } => found.extend(handlers.iter().filter_map(|h| h.name.as_ref()).map(|n| (n.name.clone(), n.span))),
            _ => {}
        }
        scan::stmt_exprs(s).into_iter().for_each(|e| scan::walrus_names(e, &mut found));
        found.into_iter().for_each(|(n, _)| *out.entry(n).or_insert(0) += 1);
        scan::child_blocks(s).into_iter().for_each(|b| assigned(b, inner, out));
    }
}

/// The body of a function or module has one statement that gives `name` a value.
pub fn has_one_value(b: &Block, name: &Name) -> bool {
    let (mut times, mut shared) = (HashMap::new(), HashSet::new());
    assigned(b, false, &mut times);
    b.iter().for_each(|s| globals(s, &mut shared));
    times.get(name) == Some(&1) && !shared.contains(name)
}

/// Names behind `global` and `nonlocal`.
fn globals(s: &Stmt, out: &mut HashSet<Name>) {
    match &s.kind {
        StmtKind::Global(names) | StmtKind::Nonlocal(names) => out.extend(names.iter().map(|n| n.name.clone())),
        StmtKind::Func(f) => f.body.iter().for_each(|s| globals(s, out)),
        StmtKind::Class(c) => c.methods.iter().flat_map(|m| &m.body).for_each(|s| globals(s, out)),
        _ => scan::child_blocks(s).into_iter().flatten().for_each(|s| globals(s, out)),
    }
}

/// How often the code mentions each name, functions and classes inside it included.
fn uses(b: &Block) -> HashMap<Name, u32> {
    fn expr(e: &Expr, out: &mut HashMap<Name, u32>) {
        match &e.kind {
            ExprKind::Name(n) => *out.entry(n.clone()).or_insert(0) += 1,
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => code(b, out),
            _ => {}
        }
        each_child(e, &mut |c| expr(c, out));
    }
    fn function(f: &FuncDef, out: &mut HashMap<Name, u32>) {
        f.params.iter().filter_map(|p| p.default.as_ref()).chain(f.decorators.iter().map(|d| &d.expr)).for_each(|e| expr(e, out));
        code(&f.body, out);
    }
    fn code(b: &Block, out: &mut HashMap<Name, u32>) {
        for s in b {
            match &s.kind {
                StmtKind::Func(f) => function(f, out),
                StmtKind::Class(c) => {
                    c.methods.iter().for_each(|m| function(m, out));
                    c.fields.iter().filter_map(|f| f.default.as_ref()).chain(c.consts.iter().map(|c| &c.2)).for_each(|e| expr(e, out));
                }
                _ => {}
            }
            scan::stmt_exprs(s).into_iter().for_each(|e| expr(e, out));
            scan::child_blocks(s).into_iter().for_each(|b| code(b, out));
        }
    }
    let mut out = HashMap::new();
    code(b, &mut out);
    out
}
