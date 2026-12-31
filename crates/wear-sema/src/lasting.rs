//! `def fib(n, memo={})` with `memo[n] = r` in the body: the default is made once, as in Python, and the next
//! call finds what the last one left in it. Other defaults are evaluated at each call, which nobody can tell apart.
//!
//! ```text
//! memo.fib = {}
//! def fib(n, memo=memo.fib): ...
//! ```

use crate::decorate::{blocks_mut, name, stmt};
use crate::scan::{self, each_child, Name};
use std::rc::Rc;
use wear_syntax::ast::*;

/// Methods that change a list, set, dict or deque.
const CHANGES: &[&str] = &[
    "append", "extend", "insert", "remove", "pop", "clear", "sort", "reverse", "update", "setdefault", "popitem", "add", "discard", "appendleft", "popleft",
    "extendleft", "tambah", "hapus",
];

pub fn module(b: &mut Block) {
    for mut s in std::mem::take(b) {
        let span = s.span;
        let mut kept = vec![];
        match &mut s.kind {
            StmtKind::Func(f) => func(f, "", &mut kept),
            StmtKind::Class(c) => {
                let c = Rc::make_mut(c);
                let class = format!("{}.", c.name.name);
                c.methods.iter_mut().for_each(|m| func(m, &class, &mut kept));
            }
            _ => blocks_mut(&mut s, &mut module),
        }
        b.extend(kept.into_iter().map(|d| stmt(d, span)));
        b.push(s);
    }
}

fn func(f: &mut Rc<FuncDef>, owner: &str, kept: &mut Vec<StmtKind>) {
    let makes = |p: &Param| p.default.as_ref().is_some_and(is_new);
    let found: Vec<usize> = (0..f.params.len()).filter(|i| makes(&f.params[*i]) && changes(&f.body, &f.params[*i].name.name)).collect();
    if found.is_empty() && !has_functions(&f.body) {
        return;
    }
    let f = Rc::make_mut(f);
    module(&mut f.body);
    for i in found {
        let p = &mut f.params[i];
        let span = p.default.as_ref().map_or(p.name.span, |d| d.span);
        let own = name(&format!("{}.{owner}{}", p.name.name, f.name.name), span);
        let value = p.default.replace(own.clone());
        // The type may name a parameter of the function itself.
        let ty = p.ty.clone().filter(|_| f.generics.is_empty());
        kept.push(StmtKind::Decl { kind: DeclKind::Var, target: own, ty, value });
    }
}

fn is_new(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::List(_) | ExprKind::Dict(_) | ExprKind::Set(_) | ExprKind::ListComp { .. } | ExprKind::SetComp { .. } | ExprKind::DictComp { .. } => true,
        ExprKind::Call { callee, .. } => matches!(&callee.kind, ExprKind::Name(n) if matches!(&**n, "list" | "dict" | "set" | "deque" | "defaultdict" | "Counter" | "OrderedDict")),
        _ => false,
    }
}

fn has_functions(b: &Block) -> bool {
    b.iter().any(|s| matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) || scan::child_blocks(s).into_iter().any(has_functions))
}

/// The body changes the value of its parameter `n`, and never gives the name another one.
fn changes(b: &Block, n: &Name) -> bool {
    fn is(e: &Expr, n: &Name) -> bool {
        matches!(&e.kind, ExprKind::Name(m) if m == n)
    }
    fn part(e: &Expr, n: &Name) -> bool {
        matches!(&e.kind, ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } if is(obj, n) || part(obj, n))
    }
    fn expr(e: &Expr, n: &Name) -> bool {
        let mut found = matches!(&e.kind, ExprKind::Call { callee, .. }
            if matches!(&callee.kind, ExprKind::Attr { obj, name, .. } if (is(obj, n) || part(obj, n)) && CHANGES.contains(&&*name.name)));
        each_child(e, &mut |x| found |= expr(x, n));
        found
    }
    /// Changed, given another value.
    fn block(b: &Block, n: &Name, out: &mut (bool, bool)) {
        for s in b {
            match &s.kind {
                StmtKind::Assign { targets, .. } => {
                    let mut names = vec![];
                    targets.iter().for_each(|t| scan::target_names(t, &mut names));
                    out.1 |= names.iter().any(|x| x.0 == *n);
                    out.0 |= targets.iter().any(|t| part(t, n));
                }
                StmtKind::Decl { target, .. } => out.1 |= is(target, n),
                StmtKind::AugAssign { target, .. } => out.0 |= is(target, n) || part(target, n),
                StmtKind::Del(e) => out.0 |= part(e, n),
                StmtKind::Func(f) if !f.params.iter().any(|p| p.name.name == *n) => block(&f.body, n, out),
                _ => {}
            }
            out.0 |= scan::stmt_exprs(s).into_iter().any(|e| expr(e, n));
            scan::child_blocks(s).into_iter().for_each(|b| block(b, n, out));
        }
    }
    let mut out = (false, false);
    block(b, n, &mut out);
    out == (true, false)
}
