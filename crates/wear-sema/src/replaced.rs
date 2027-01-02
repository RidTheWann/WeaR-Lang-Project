//! `inc = twice(inc)` behind `def inc`: the same as `@twice` in front of it. What runs before that line still sees the
//! function without the decorator.

use crate::decorate::{blocks_mut, exprs_mut, rewrite, rewrite_expr};
use crate::rebind::MARK;
use crate::scan::Name;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::marks::Mark;

/// True: there are new decorators.
pub fn module(b: &mut Block) -> bool {
    let mut count = 0;
    block(b, &mut count);
    count > 0
}

fn block(b: &mut Block, count: &mut usize) {
    for s in b.iter_mut() {
        match &mut s.kind {
            StmtKind::Func(f) => function(f, count),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| function(m, count)),
            _ => blocks_mut(s, &mut |b| block(b, count)),
        }
    }
    let mut at = 0;
    while at < b.len() {
        if let Some((n, new)) = wrapped(&b[at]) {
            let assigned = |s: &Stmt| matches!(&s.kind, StmtKind::Assign { targets, .. } if targets.iter().any(|t| matches!(&t.kind, ExprKind::Name(m) if *m == n)));
            let from = b[..at].iter().rposition(|s| matches!(&s.kind, StmtKind::Func(f) if f.name.name == n && !f.is_async));
            if let Some(from) = from.filter(|from| !b[*from..at].iter().any(assigned)) {
                *count += 1;
                b.remove(at);
                let StmtKind::Func(f) = &mut b[from].kind else { unreachable!() };
                let mut plain = f.clone();
                Rc::make_mut(f).decorators.insert(0, new);
                // Uses between the two lines
                let own: Name = format!("{n}{MARK}{}", 90 + *count).into();
                let mut used = false;
                for s in &mut b[from + 1..at] {
                    uses(s, &n, &own, &mut used);
                }
                if used {
                    let p = Rc::make_mut(&mut plain);
                    p.name.name = own.clone();
                    rewrite(&mut p.body, &mut |e| rename(e, &n, &own, &mut false));
                    let span = b[from].span;
                    b.insert(from, Stmt { kind: StmtKind::Func(plain), span });
                    at += 1;
                }
                continue;
            }
        }
        at += 1;
    }
}

fn function(f: &mut Rc<FuncDef>, count: &mut usize) {
    if f.body.marks().has(Mark::FUNC) {
        block(&mut Rc::make_mut(f).body, count);
    }
}

/// `f = d(f)`: the name and the decorator.
fn wrapped(s: &Stmt) -> Option<(Name, Decorator)> {
    let StmtKind::Assign { targets, value } = &s.kind else { return None };
    let ([Expr { kind: ExprKind::Name(n), .. }], ExprKind::Call { callee, args }) = (&targets[..], &value.kind) else { return None };
    let [Arg { name: None, value: Expr { kind: ExprKind::Name(a), .. } }] = &args[..] else { return None };
    (a == n).then(|| (n.clone(), Decorator { expr: (**callee).clone(), span: s.span }))
}

fn rename(e: &mut Expr, n: &Name, own: &Name, used: &mut bool) {
    if let ExprKind::Name(m) = &mut e.kind {
        if m == n {
            *m = own.clone();
            *used = true;
        }
    }
}

/// What the statement itself runs, not the functions that it defines.
fn uses(s: &mut Stmt, n: &Name, own: &Name, used: &mut bool) {
    if !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) {
        exprs_mut(s, &mut |e| rewrite_expr(e, &mut |e| rename(e, n, own, used)));
        blocks_mut(s, &mut |b| b.iter_mut().for_each(|s| uses(s, n, own, used)));
    }
}
