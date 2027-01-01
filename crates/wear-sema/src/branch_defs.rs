//! A `def` inside a branch or a loop whose name is used behind it:
//!
//! ```text
//! if fast:                                     if fast:
//!     def step(x): return x * 2                    def step1(x): return x * 2
//! else:                                  =>        step = step1
//!     def step(x): return x + 1                else:
//! print(step(5))                                   def step2(x): return x + 1
//!                                                  step = step2
//!                                              print(step(5))
//! ```
//!
//! Python makes a variable of every `def`. Here a function belongs to its block, and only a variable lives on.

use crate::decorate::{blocks_mut, name};
use crate::rebind::{everywhere, MARK};
use crate::scan::{self, Name};
use std::rc::Rc;
use wear_syntax::ast::*;

pub fn module(body: &mut Block) {
    let mut count = 0;
    scope(body, &mut count);
}

/// The code of one function or of the module, then the functions in it.
fn scope(b: &mut Block, count: &mut usize) {
    let mut names = vec![];
    for s in b.iter() {
        scan::child_blocks(s).into_iter().for_each(|b| defined(b, &mut names));
    }
    names.sort();
    names.dedup();
    for n in names {
        if !imported(b, &n) && reads_outside(b, &n) {
            as_variable(b, &n, count);
        }
    }
    functions(b, count);
}

fn functions(b: &mut Block, count: &mut usize) {
    for s in b {
        match &mut s.kind {
            StmtKind::Func(f) => {
                if has_inner(&f.body) {
                    scope(&mut Rc::make_mut(f).body, count);
                }
            }
            StmtKind::Class(c) if c.methods.iter().any(|m| has_inner(&m.body)) => {
                Rc::make_mut(c).methods.iter_mut().filter(|m| has_inner(&m.body)).for_each(|m| scope(&mut Rc::make_mut(m).body, count));
            }
            _ => blocks_mut(s, &mut |b| functions(b, count)),
        }
    }
}

fn has_inner(b: &Block) -> bool {
    b.iter().any(|s| matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) || scan::child_blocks(s).into_iter().any(has_inner))
}

/// The names of the functions in a block and the blocks in it.
fn defined(b: &Block, out: &mut Vec<Name>) {
    for s in b {
        if let StmtKind::Func(f) = &s.kind {
            out.push(f.name.name.clone());
        }
        scan::child_blocks(s).into_iter().for_each(|b| defined(b, out));
    }
}

fn imported(b: &Block, n: &Name) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Import(Import::From { names, .. }) => names.iter().any(|(m, alias)| alias.as_ref().unwrap_or(m).name == *n),
        _ => scan::child_blocks(s).into_iter().any(|b| imported(b, n)),
    })
}

fn is_def(s: &Stmt, n: &Name) -> bool {
    matches!(&s.kind, StmtKind::Func(f) if f.name.name == *n)
}

/// Something outside of the blocks with a `def` of this name uses it.
fn reads_outside(b: &Block, n: &Name) -> bool {
    b.iter().any(|s| {
        let here = match &s.kind {
            StmtKind::Func(f) => !is_def(s, n) && scan::unbound_names(&f.params, &f.body).iter().any(|u| u.0 == *n),
            StmtKind::Class(c) => c.methods.iter().any(|m| scan::unbound_names(&m.params, &m.body).iter().any(|u| u.0 == *n)),
            _ => scan::stmt_exprs(s).into_iter().any(|e| mentions(e, n)),
        };
        here || scan::child_blocks(s).into_iter().any(|b| !b.iter().any(|s| is_def(s, n)) && reads_outside(b, n))
    })
}

fn mentions(e: &Expr, n: &Name) -> bool {
    scan::free_in_expr(e).contains(n)
}

fn as_variable(b: &mut Block, n: &Name, count: &mut usize) {
    let mut i = 0;
    while i < b.len() {
        if is_def(&b[i], n) {
            *count += 1;
            let new: Name = format!("{n}{MARK}f{count}").into();
            let span = b[i].span;
            if let StmtKind::Func(f) = &mut b[i].kind {
                let f = Rc::make_mut(f);
                f.name.name = new.clone();
                if scan::unbound_names(&f.params, &f.body).iter().any(|u| u.0 == *n) {
                    // It calls itself.
                    everywhere(&mut f.body, n, &new);
                }
                let at = f.name.span;
                let kind = StmtKind::Assign { targets: vec![name(n, at)], value: name(&new, at) };
                b.insert(i + 1, Stmt { kind, span });
            }
            i += 1;
        } else if !matches!(b[i].kind, StmtKind::Func(_) | StmtKind::Class(_)) {
            blocks_mut(&mut b[i], &mut |b| as_variable(b, n, count));
        }
        i += 1;
    }
}
