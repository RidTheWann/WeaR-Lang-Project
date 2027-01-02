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
//!
//! The other way round, a name may mean a function first and something else later: after `def count(xs): ...`,
//! `print(count(a))`, `count = 3` the function gets a name of its own.

use crate::decorate::{blocks_mut, name};
use crate::rebind::{everywhere, everywhere_in, MARK};
use crate::scan::{self, Name};
use wear_syntax::map::HashMap;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::marks::Mark;

pub fn module(body: &mut Block) {
    let mut count = 0;
    scope(body, true, &mut count);
}

/// `for f in (one, two): print(f(5))` and then `def f(x)`, or `f = None` in front of it: the variable gets a name of its own.
/// Before `outlive.rs`, for which the calls of the function would be uses of the variable.
pub fn variables_first(b: &mut Block) {
    let mut count = 0;
    first(b, &mut count);
}

fn first(b: &mut Block, count: &mut usize) {
    // The first statement that gives a value to a name.
    let mut given: HashMap<Name, usize> = HashMap::default();
    let end = b.iter().rposition(|s| matches!(s.kind, StmtKind::Func(_))).map_or(0, |last| last + 1);
    for j in 0..end {
        if let StmtKind::Func(f) = &b[j].kind {
            let n = f.name.name;
            let is_def = |s: &Stmt| matches!(&s.kind, StmtKind::Func(f) if f.name.name == n);
            let own = |s: &Stmt| !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_));
            let Some(&i) = given.get(&n).filter(|i| !is_def(&b[**i])) else {
                given.entry(n).or_insert(j);
                continue;
            };
            if !b[i..j].iter().any(is_def) && !b[i..j].iter().any(|s| !own(s) && mentions_inside(s, &n)) {
                *count += 1;
                let new: Name = format!("{n}{MARK}v{count}").into();
                b[i..j].iter_mut().filter(|s| own(s)).for_each(|s| everywhere(std::slice::from_mut(s), &n, &new));
                given.insert(n, j);
            }
        } else {
            each_given(&b[j], &mut |n| {
                given.entry(n).or_insert(j);
            });
        }
    }
    for s in b {
        match &mut s.kind {
            StmtKind::Func(f) => first_in(f, count),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| first_in(m, count)),
            _ => {}
        }
    }
}

fn first_in(f: &mut Rc<FuncDef>, count: &mut usize) {
    if f.body.marks().own.has(Mark::FUNC | Mark::TYPE) {
        first(&mut Rc::make_mut(f).body, count);
    }
}

/// A function or a class uses the name of something outside.
fn mentions_inside(s: &Stmt, n: &Name) -> bool {
    match &s.kind {
        StmtKind::Func(f) => scan::free_names(&f.params, &f.body).contains(n),
        StmtKind::Class(c) => c.methods.iter().any(|m| scan::free_names(&m.params, &m.body).contains(n)),
        _ => false,
    }
}

/// The code of one function or of the module, then the functions in it.
fn scope(b: &mut Block, top: bool, count: &mut usize) {
    for n in replaced(b, top, count) {
        as_variable(b, &n, count);
    }
    let mut names = vec![];
    for s in b.iter() {
        scan::child_blocks(s).for_each(|b| defined(b, &mut names));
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

/// Functions whose name gets another meaning further down, and that are used before. The result: those that may
/// get another one, `if fast: step = quick`, so that from there on the name is the one or the other.
fn replaced(b: &mut Block, top: bool, count: &mut usize) -> Vec<Name> {
    let mut either = vec![];
    // The statements that give a value to the name of a function, also in a branch or a loop. What is renamed below
    // stands in front of the next one that counts.
    let mut given: HashMap<Name, Vec<usize>> = HashMap::default();
    for s in b.iter() {
        if let StmtKind::Func(f) = &s.kind {
            given.insert(f.name.name, vec![]);
        }
    }
    if given.is_empty() {
        return either;
    }
    for (j, s) in b.iter().enumerate() {
        let mut add = |n| if let Some(at) = given.get_mut(&n) { at.push(j) };
        each_given(s, &mut add);
        each_given_inside(s, &mut add);
    }
    for i in 0..b.len() {
        let StmtKind::Func(f) = &b[i].kind else { continue };
        let n = f.name.name.clone();
        let Some(j) = given.get(&n).and_then(|at| at.iter().copied().find(|j| *j > i)) else { continue };
        let used = b[i + 1..j].iter().any(|s| !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) && uses(s, &n));
        if !gives(&b[j], &n) && b[j..].iter().any(|s| calls(s, &n)) {
            if (used || !top) && !either.contains(&n) {
                either.push(n);
            }
            continue;
        }
        // `f = deco(f)` is no other meaning, and a second `def` right behind the first one is a mistake.
        let passes = matches!(&b[j].kind, StmtKind::Assign { value: Expr { kind: ExprKind::Call { args, .. }, .. }, .. }
            if args.iter().any(|a| matches!(&a.value.kind, ExprKind::Name(a) if *a == n)));
        if passes || !used {
            continue;
        }
        *count += 1;
        let new: Name = format!("{n}{MARK}f{count}").into();
        if let StmtKind::Func(f) = &mut b[i].kind {
            Rc::make_mut(f).name.name = new.clone();
        }
        // Functions above it that call it, and itself, too.
        everywhere(&mut b[..j], &n, &new);
        if let StmtKind::Assign { value, .. } = &mut b[j].kind {
            everywhere_in(value, &n, &new);
        }
    }
    either
}

/// The statement itself gives this name a value.
fn gives(s: &Stmt, n: &Name) -> bool {
    let mut found = false;
    each_given(s, &mut |m| found |= m == *n);
    found
}

/// The names that the statement itself gives a value.
fn each_given(s: &Stmt, f: &mut dyn FnMut(Name)) {
    match &s.kind {
        StmtKind::Func(def) => f(def.name.name),
        StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| scan::each_target(t, &mut |n, _| f(n))),
        StmtKind::For { target, .. } => scan::each_target(target, &mut |n, _| f(n)),
        _ => {}
    }
}

/// Those that an assignment in a branch or a loop gives a value.
fn each_given_inside(s: &Stmt, f: &mut dyn FnMut(Name)) {
    for s in scan::child_blocks(s).flatten() {
        if matches!(s.kind, StmtKind::Assign { .. } | StmtKind::For { .. }) {
            each_given(s, f);
        }
        each_given_inside(s, f);
    }
}

fn calls(s: &Stmt, n: &Name) -> bool {
    fn inside(e: &Expr, n: &Name) -> bool {
        let mut found = matches!(&e.kind, ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Name(m) if m == n));
        scan::each_child(e, &mut |c| found |= inside(c, n));
        found
    }
    scan::stmt_exprs(s).any(|e| inside(e, n)) || scan::child_blocks(s).flatten().any(|s| calls(s, n))
}

fn uses(s: &Stmt, n: &Name) -> bool {
    scan::stmt_exprs(s).any(|e| mentions(e, n)) || scan::child_blocks(s).flatten().any(|s| uses(s, n))
}

fn functions(b: &mut Block, count: &mut usize) {
    for s in b {
        match &mut s.kind {
            StmtKind::Func(f) => {
                if has_inner(f) {
                    scope(&mut Rc::make_mut(f).body, false, count);
                }
            }
            StmtKind::Class(c) if c.methods.iter().any(|m| has_inner(m)) => {
                Rc::make_mut(c).methods.iter_mut().filter(|m| has_inner(m)).for_each(|m| scope(&mut Rc::make_mut(m).body, false, count));
            }
            _ => blocks_mut(s, &mut |b| functions(b, count)),
        }
    }
}

fn has_inner(f: &FuncDef) -> bool {
    f.body.marks().own.has(Mark::FUNC | Mark::TYPE)
}

/// The names of the functions in a block and the blocks in it.
fn defined(b: &Block, out: &mut Vec<Name>) {
    for s in b {
        if let StmtKind::Func(f) = &s.kind {
            out.push(f.name.name.clone());
        }
        scan::child_blocks(s).for_each(|b| defined(b, out));
    }
}

fn imported(b: &Block, n: &Name) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Import(Import::From { names, .. }) => names.iter().any(|(m, alias)| alias.as_ref().unwrap_or(m).name == *n),
        _ => scan::child_blocks(s).any(|b| imported(b, n)),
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
            _ => scan::stmt_exprs(s).any(|e| mentions(e, n)),
        };
        here || scan::child_blocks(s).any(|b| !b.iter().any(|s| is_def(s, n)) && reads_outside(b, n))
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
