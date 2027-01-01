//! `for i in xs: ...` and then `print(i)`: in Python the variable of a loop goes on living.
//!
//! In WeaR every round has its own variable. Where its value is read behind the loop, the loop is
//! rewritten to `for __for_i in xs: i = __for_i; ...`, so that `i` is a variable of the function.

use crate::scan::{self, Name};
use std::collections::HashSet;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

pub fn module(body: &mut Block) {
    let mut used: HashSet<Name> = HashSet::new();
    fn of_functions(b: &Block, used: &mut HashSet<Name>) {
        for s in b {
            let fs = match &s.kind {
                StmtKind::Func(f) => std::slice::from_ref(f),
                StmtKind::Class(c) => &c.methods[..],
                StmtKind::Enum(c) => &c.methods[..],
                StmtKind::Extend(c) => &c.methods[..],
                _ => &[],
            };
            for f in fs {
                used.extend(scan::unbound_names(&f.params, &f.body).into_iter().map(|n| n.0));
            }
            scan::child_blocks(s).into_iter().for_each(|b| of_functions(b, used));
        }
    }
    of_functions(body, &mut used);
    read_inside(body, &mut vec![], &mut used);
    let mut globals = vec![];
    scan::declared_globals(body, &mut globals);
    used.extend(globals.into_iter().map(|g| g.name));
    function(body, &used);
    inside(body);
}

/// The functions of a block, wherever they are.
fn inside(b: &mut Block) {
    let func = |f: &mut Rc<FuncDef>| {
        if !has_loop(&f.body) {
            return;
        }
        let f = Rc::make_mut(f);
        let mut globals = vec![];
        scan::declared_globals(&f.body, &mut globals);
        let mut kept = globals.into_iter().map(|g| g.name).collect();
        nonlocals(&f.body, &mut kept);
        read_inside(&f.body, &mut vec![], &mut kept);
        function(&mut f.body, &kept);
        inside(&mut f.body);
    };
    for s in b {
        match &mut s.kind {
            StmtKind::Func(f) => func(f),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(func),
            StmtKind::Enum(c) => Rc::make_mut(c).methods.iter_mut().for_each(func),
            StmtKind::Extend(c) => Rc::make_mut(c).methods.iter_mut().for_each(func),
            _ => crate::decorate::blocks_mut(s, &mut |b| inside(b)),
        }
    }
}

/// The names in `nonlocal`, also in functions inside this one.
fn nonlocals(b: &Block, out: &mut HashSet<Name>) {
    for s in b {
        match &s.kind {
            StmtKind::Nonlocal(names) => out.extend(names.iter().map(|n| n.name.clone())),
            StmtKind::Func(f) => nonlocals(&f.body, out),
            _ => {}
        }
        scan::child_blocks(s).into_iter().for_each(|b| nonlocals(b, out));
    }
}

/// Names that the functions in this block read, but for those defined in a loop over that name: they mean the one
/// of their round. `loops`: the names of the loops around the block.
fn read_inside(b: &Block, loops: &mut Vec<Name>, out: &mut HashSet<Name>) {
    for s in b {
        let around = loops.len();
        match &s.kind {
            StmtKind::Func(f) => {
                let names = scan::unbound_names(&f.params, &f.body).into_iter().map(|n| n.0);
                out.extend(names.filter(|n| !loops.contains(n)));
            }
            StmtKind::For { target, .. } => {
                let mut names = vec![];
                scan::target_names(target, &mut names);
                loops.extend(names.into_iter().map(|n| n.0));
            }
            _ => {}
        }
        for e in scan::stmt_exprs(s) {
            lambdas(e, loops, out);
        }
        scan::child_blocks(s).into_iter().for_each(|b| read_inside(b, loops, out));
        loops.truncate(around);
    }
}

/// `read = lambda: now` in front of `for now in times:`
fn lambdas(e: &Expr, loops: &[Name], out: &mut HashSet<Name>) {
    if let ExprKind::Lambda { params, body } = &e.kind {
        out.extend(scan::free_in_lambda(params, body).into_iter().filter(|n| !loops.contains(n)));
    }
    scan::each_child(e, &mut |c| lambdas(c, loops, out));
}

fn has_loop(b: &Block) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::For { .. } => true,
        StmtKind::Func(f) => has_loop(&f.body),
        _ => scan::child_blocks(s).into_iter().any(has_loop),
    })
}

/// `kept`: names that others may read at any time.
fn function(b: &mut Block, kept: &HashSet<Name>) {
    let mut names = vec![];
    loop_names(b, &mut names);
    names.sort();
    names.dedup();
    let mut found = HashSet::new();
    for n in names {
        let mut l = Live { name: n.clone(), found: HashSet::new(), stop: false, next: false, error: false };
        let out = kept.contains(&n);
        l.error = out;
        l.block(b, out);
        found.extend(l.found.into_iter().map(|at| (at, n.clone())));
    }
    if !found.is_empty() {
        rewrite(b, &found);
    }
}

fn loop_names(b: &Block, out: &mut Vec<Name>) {
    for s in b {
        if let StmtKind::For { target, .. } = &s.kind {
            let mut names = vec![];
            scan::target_names(target, &mut names);
            out.extend(names.into_iter().map(|n| n.0));
        }
        scan::child_blocks(s).into_iter().for_each(|b| loop_names(b, out));
    }
}

fn rewrite(b: &mut Block, found: &HashSet<(Span, Name)>) {
    for s in b {
        let at = s.span;
        if let StmtKind::For { target, body, .. } = &mut s.kind {
            let mut first = vec![];
            rename(target, &mut |n, span| {
                if !found.contains(&(at, n.clone())) {
                    return;
                }
                let hidden: Name = format!("__for_{n}").into();
                let name = |n: &Name| Expr { kind: ExprKind::Name(n.clone()), span };
                first.push(Stmt { kind: StmtKind::Assign { targets: vec![name(n)], value: name(&hidden) }, span });
                *n = hidden;
            });
            body.splice(0..0, first);
        }
        crate::decorate::blocks_mut(s, &mut |b| rewrite(b, found));
    }
}

fn rename(t: &mut Expr, f: &mut dyn FnMut(&mut Name, Span)) {
    match &mut t.kind {
        ExprKind::Name(n) => f(n, t.span),
        ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter_mut().for_each(|t| rename(t, f)),
        ExprKind::Star(t) => rename(t, f),
        _ => {}
    }
}

/// Finds the loops after which `name` may be read, going through the code backwards.
struct Live {
    name: Name,
    found: HashSet<Span>,
    /// The name may be read after `break`, after `continue`, and where an error is caught.
    stop: bool,
    next: bool,
    error: bool,
}

impl Live {
    fn block(&mut self, b: &Block, mut live: bool) -> bool {
        for s in b.iter().rev() {
            live = self.stmt(s, live) || self.error;
        }
        live
    }

    fn binds(&self, t: &Expr) -> bool {
        let mut names = vec![];
        scan::target_names(t, &mut names);
        names.iter().any(|n| n.0 == self.name)
    }

    fn reads(&self, e: &Expr) -> bool {
        reads(e, &self.name)
    }

    fn stmt(&mut self, s: &Stmt, live: bool) -> bool {
        match &s.kind {
            StmtKind::Assign { targets, value } => {
                let set = targets.iter().any(|t| self.binds(t));
                (live && !set) || self.reads(value) || targets.iter().any(|t| !self.binds(t) && self.reads(t))
            }
            StmtKind::Decl { target, value, .. } => (live && !(self.binds(target) && value.is_some())) || value.as_ref().is_some_and(|v| self.reads(v)),
            StmtKind::If { branches, orelse } => {
                let mut any = match orelse {
                    Some(b) => self.block(b, live),
                    None => live,
                };
                for (c, b) in branches {
                    any |= self.block(b, live) | self.reads(c);
                }
                any
            }
            StmtKind::While { cond, body, orelse } => {
                let mut head = match orelse {
                    Some(b) => self.block(b, live),
                    None => live,
                };
                head |= self.reads(cond);
                self.rounds(body, head, live)
            }
            StmtKind::For { target, iter, body, orelse } => {
                let mut head = match orelse {
                    Some(b) => self.block(b, live),
                    None => live,
                };
                let own = self.binds(target);
                if own && (head || self.error || (live && breaks(body))) {
                    self.found.insert(s.span);
                }
                if own {
                    self.round(body, head, live);
                } else {
                    head = self.rounds(body, head, live);
                }
                let full = match &iter.kind {
                    ExprKind::Str(s) => !s.is_empty(),
                    ExprKind::List(xs) | ExprKind::Tuple(xs) | ExprKind::Set(xs) => !xs.is_empty(),
                    _ => false,
                };
                (head && !(own && full)) || self.reads(iter)
            }
            StmtKind::Match { subject, arms } => {
                let mut any = live || self.reads(subject);
                for a in arms {
                    any |= self.block(&a.body, live) || a.guard.as_ref().is_some_and(|g| self.reads(g));
                }
                any
            }
            StmtKind::Try { body, handlers, orelse, finally } => {
                let end = match finally {
                    Some(b) => self.block(b, live),
                    None => live,
                };
                let caught = handlers.iter().fold(false, |any, h| self.block(&h.body, end) || any);
                let last = match orelse {
                    Some(b) => self.block(b, end),
                    None => end,
                };
                let before = self.error;
                self.error |= caught || (finally.is_some() && end);
                let r = self.block(body, last);
                self.error = before;
                r
            }
            StmtKind::Return(e) => e.as_ref().is_some_and(|e| self.reads(e)),
            StmtKind::Raise(a, b) => a.iter().chain(b).any(|e| self.reads(e)),
            StmtKind::Break => self.stop,
            StmtKind::Continue => self.next,
            StmtKind::Func(f) => live || scan::unbound_names(&f.params, &f.body).iter().any(|n| n.0 == self.name),
            _ => live || scan::stmt_exprs(s).into_iter().any(|e| self.reads(e)),
        }
    }

    /// Whether the name may be read at the start of a round. What one round reads, the one before it leaves; the body
    /// is looked at again only if that is news, because it may contain more loops.
    fn rounds(&mut self, body: &Block, head: bool, stop: bool) -> bool {
        let first = self.round(body, head, stop);
        if first && !head {
            self.round(body, true, stop);
        }
        head || first
    }

    fn round(&mut self, body: &Block, next: bool, stop: bool) -> bool {
        let outer = (self.next, self.stop);
        (self.next, self.stop) = (next, stop);
        let r = self.block(body, next);
        (self.next, self.stop) = outer;
        r
    }
}

/// The loop around this block can be left with `break`.
fn breaks(b: &Block) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Break => true,
        StmtKind::While { orelse, .. } | StmtKind::For { orelse, .. } => orelse.as_ref().is_some_and(breaks),
        _ => scan::child_blocks(s).into_iter().any(breaks),
    })
}

fn reads(e: &Expr, name: &Name) -> bool {
    let param = |ps: &[Param]| ps.iter().any(|p| p.name.name == *name);
    match &e.kind {
        ExprKind::Name(n) => n == name,
        ExprKind::Walrus { name: n, value } => n.name == *name || reads(value, name),
        ExprKind::Lambda { params, body } => {
            params.iter().filter_map(|p| p.default.as_ref()).any(|d| reads(d, name)) || (!param(params) && scan::free_in_lambda(params, body).contains(name))
        }
        ExprKind::ListComp { elt, clauses } | ExprKind::SetComp { elt, clauses } | ExprKind::GenExp { elt, clauses } => {
            scan::free_in_comp(elt, clauses).contains(name)
        }
        ExprKind::DictComp { key, value, clauses } => scan::free_in_comp(key, clauses).contains(name) || scan::free_in_comp(value, clauses).contains(name),
        _ => {
            let mut any = false;
            scan::each_child(e, &mut |c| any = any || reads(c, name));
            any
        }
    }
}
