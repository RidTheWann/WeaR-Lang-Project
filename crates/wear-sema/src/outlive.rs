//! `for i in xs: ...` and then `print(i)`: in Python the variable of a loop goes on living.
//!
//! In WeaR every round has its own variable. Where its value is read behind the loop, the loop is
//! rewritten to `for __for_i in xs: i = __for_i; ...`, so that `i` is a variable of the function.
//!
//! The same for the names of patterns: `case ["go", place]:` with `print(place)` behind the `match` becomes
//! `case ["go", __case_place]: place = __case_place; ...`. In Python the names have their new values even if
//! the guard says no: `case [n] if n > 3` becomes `case [__case_n] if __bound(n := __case_n) and n > 3`.

use crate::scan::{self, Name};
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::marks::Mark;
use wear_syntax::source::Span;

/// The library function that gives a name its value in front of a guard.
pub const BOUND: &str = "__bound";

pub fn module(body: &mut Block) {
    let names = loop_names(body);
    if !names.is_empty() {
        let mut used = HashSet::default();
        let any = names.iter().copied().collect();
        of_functions(body, &any, &mut used);
        read_inside(body, &any, &mut vec![], &mut used);
        let mut globals = vec![];
        scan::declared_globals(body, &mut globals);
        used.extend(globals.into_iter().map(|g| g.name));
        let found = outliving(body, names, &used);
        if !found.is_empty() {
            rewrite(body, &found);
        }
    }
    inside(body);
}

/// Names that the functions in this block and the methods of its classes read, all those in `names` among them.
fn of_functions(b: &Block, names: &HashSet<Name>, used: &mut HashSet<Name>) {
    for s in b {
        let fs = match &s.kind {
            StmtKind::Func(f) => std::slice::from_ref(f),
            StmtKind::Class(c) => &c.methods[..],
            StmtKind::Enum(c) => &c.methods[..],
            StmtKind::Extend(c) => &c.methods[..],
            _ => &[],
        };
        for f in fs.iter().filter(|f| scan::mentions_any(&f.params, &f.body, &|n| names.contains(&n))) {
            used.extend(scan::unbound_names(&f.params, &f.body).into_iter().map(|n| n.0));
        }
        scan::child_blocks(s).for_each(|b| of_functions(b, names, used));
    }
}

/// The functions of a block, wherever they are.
fn inside(b: &mut Block) {
    let func = |f: &mut Rc<FuncDef>| {
        let has = f.body.marks();
        if !has.has(Mark::BINDS) {
            return;
        }
        let names = loop_names(&f.body);
        // Only the code itself can read them.
        let alone = !has.has(Mark::FUNC | Mark::TYPE | Mark::LAMBDA | Mark::GLOBAL);
        if !names.is_empty() {
            let mut kept = HashSet::default();
            if !alone {
                let mut globals = vec![];
                scan::declared_globals(&f.body, &mut globals);
                kept.extend(globals.into_iter().map(|g| g.name));
                nonlocals(&f.body, &mut kept);
                read_inside(&f.body, &names.iter().copied().collect(), &mut vec![], &mut kept);
            }
            let found = outliving(&f.body, names, &kept);
            if !found.is_empty() {
                rewrite(&mut Rc::make_mut(f).body, &found);
            }
        }
        if !alone {
            inside(&mut Rc::make_mut(f).body);
        }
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
        scan::child_blocks(s).for_each(|b| nonlocals(b, out));
    }
}

/// Names that the functions in this block read, all those in `names` among them, but for those defined in a loop over
/// that name: they mean the one of their round. `loops`: the names of the loops and cases around the block.
fn read_inside(b: &Block, names: &HashSet<Name>, loops: &mut Vec<Name>, out: &mut HashSet<Name>) {
    for s in b {
        let around = loops.len();
        match &s.kind {
            StmtKind::Func(f) if scan::mentions_any(&f.params, &f.body, &|n| names.contains(&n)) => {
                let read = scan::unbound_names(&f.params, &f.body).into_iter().map(|n| n.0);
                out.extend(read.filter(|n| !loops.contains(n)));
            }
            StmtKind::For { target, .. } => scan::each_target(target, &mut |n, _| loops.push(n)),
            StmtKind::Match { arms, .. } => {
                for a in arms {
                    loops.extend(captures(a));
                    read_inside(&a.body, names, loops, out);
                    loops.truncate(around);
                }
                continue;
            }
            _ => {}
        }
        for e in scan::stmt_exprs(s) {
            lambdas(e, loops, out);
        }
        scan::child_blocks(s).for_each(|b| read_inside(b, names, loops, out));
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

/// The names that a `case` gives values to. One with a capital letter may be a variant, as in `case Empty:`.
fn captures(a: &MatchArm) -> Vec<Name> {
    let mut names = vec![];
    a.patterns.iter().for_each(|p| scan::pattern_names(p, &mut names));
    names.retain(|n| !n.starts_with(char::is_uppercase));
    names
}

/// The names of loops and cases that the code mentions outside of these. But for those that functions read, only they can
/// be read behind a loop, which is so rare that this question comes before the one where exactly that is.
struct Mentions {
    /// The names, and whether they were found.
    names: HashMap<Name, bool>,
    /// Those that belong to the loops, cases and comprehensions around this place.
    around: Vec<Name>,
}

impl Mentions {
    /// Takes the others out of `names`.
    fn outside(b: &Block, names: &mut Vec<Name>) {
        if names.is_empty() {
            return;
        }
        let mut m = Mentions { names: names.iter().map(|n| (*n, false)).collect(), around: vec![] };
        m.block(b);
        names.retain(|n| m.names[n]);
    }

    fn found(&mut self, n: Name) {
        self.names.entry(n).and_modify(|found| *found = true);
    }

    fn name(&mut self, n: Name) {
        if !self.around.contains(&n) {
            self.found(n);
        }
    }

    /// The name belongs to a loop from here on. The value of a loop inside one of the same name can be read in the outer one.
    fn bind(&mut self, n: Name) {
        if self.around.contains(&n) {
            self.found(n);
        }
        self.around.push(n);
    }

    fn block(&mut self, b: &Block) {
        for s in b {
            let outer = self.around.len();
            match &s.kind {
                StmtKind::For { target, iter, body, orelse } => {
                    self.expr(iter);
                    scan::each_target(target, &mut |n, _| self.bind(n));
                    self.block(body);
                    self.around.truncate(outer);
                    orelse.iter().for_each(|b| self.block(b));
                }
                StmtKind::Match { subject, arms } => {
                    self.expr(subject);
                    for a in arms {
                        let mut values = vec![];
                        a.patterns.iter().for_each(|p| scan::pattern_values(p, &mut values));
                        values.into_iter().for_each(|e| self.expr(e));
                        captures(a).into_iter().for_each(|n| self.bind(n));
                        a.guard.iter().for_each(|g| self.expr(g));
                        self.block(&a.body);
                        self.around.truncate(outer);
                    }
                }
                StmtKind::Assign { targets, value } => {
                    targets.iter().for_each(|t| self.target(t));
                    self.expr(value);
                }
                StmtKind::Decl { target, value, .. } => {
                    self.target(target);
                    value.iter().for_each(|v| self.expr(v));
                }
                _ => {
                    scan::stmt_exprs(s).for_each(|e| self.expr(e));
                    scan::child_blocks(s).for_each(|b| self.block(b));
                }
            }
        }
    }

    /// A name that gets a value is not read.
    fn target(&mut self, t: &Expr) {
        match &t.kind {
            ExprKind::Name(_) => {}
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| self.target(t)),
            ExprKind::Star(t) => self.target(t),
            _ => self.expr(t),
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(n) => self.name(*n),
            ExprKind::Walrus { name, value } => {
                self.name(name.name);
                self.expr(value);
            }
            ExprKind::ListComp { elt, clauses } | ExprKind::SetComp { elt, clauses } | ExprKind::GenExp { elt, clauses } => self.comprehension(clauses, &[elt]),
            ExprKind::DictComp { key, value, clauses } => self.comprehension(clauses, &[key, value]),
            _ => scan::children(e, |c| self.expr(c)),
        }
    }

    fn comprehension(&mut self, clauses: &[CompClause], parts: &[&Expr]) {
        let outer = self.around.len();
        for c in clauses {
            match c {
                CompClause::For { target, iter } => {
                    self.expr(iter);
                    scan::each_target(target, &mut |n, _| self.around.push(n));
                }
                CompClause::If(c) => self.expr(c),
            }
        }
        parts.iter().for_each(|p| self.expr(p));
        self.around.truncate(outer);
    }
}

/// The loops and cases after which one of their names may be read. `names`: what the loops and cases in the block give
/// values to, `kept`: names that others may read at any time.
fn outliving(b: &Block, names: Vec<Name>, kept: &HashSet<Name>) -> HashSet<(Span, Name)> {
    let mut found = HashSet::default();
    let (mut names, read): (Vec<Name>, Vec<Name>) = names.into_iter().partition(|n| !kept.contains(n));
    Mentions::outside(b, &mut names);
    for name in names.into_iter().chain(read) {
        let out = kept.contains(&name);
        let mut l = Live { name, found: HashSet::default(), stop: false, next: false, error: out };
        l.block(b, out);
        found.extend(l.found.into_iter().map(|at| (at, name)));
    }
    found
}

/// The names that loops and cases in this block give values to.
fn loop_names(b: &Block) -> Vec<Name> {
    fn block(b: &Block, out: &mut Vec<Name>) {
        for s in b {
            match &s.kind {
                StmtKind::For { target, .. } => scan::each_target(target, &mut |n, _| out.push(n)),
                StmtKind::Match { arms, .. } => out.extend(arms.iter().flat_map(captures)),
                _ => {}
            }
            scan::child_blocks(s).for_each(|b| block(b, out));
        }
    }
    let mut names = vec![];
    block(b, &mut names);
    names.sort();
    names.dedup();
    names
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
        if let StmtKind::Match { arms, .. } = &mut s.kind {
            arms.iter_mut().for_each(|a| rewrite_case(a, found));
        }
        crate::decorate::blocks_mut(s, &mut |b| rewrite(b, found));
    }
}

fn rewrite_case(a: &mut MatchArm, found: &HashSet<(Span, Name)>) {
    let mut names = captures(a);
    names.sort();
    names.dedup();
    names.retain(|n| found.contains(&(a.span, n.clone())));
    let mut first = vec![];
    for n in names.into_iter().rev() {
        let hidden: Name = format!("__case_{n}").into();
        let mut span = a.span;
        a.patterns.iter_mut().for_each(|p| {
            rename_pattern(p, &mut |i| {
                if i.name == n {
                    (i.name, span) = (hidden.clone(), i.span);
                }
            })
        });
        let kind = |kind: ExprKind| Expr { kind, span };
        let (new, name) = (kind(ExprKind::Name(hidden)), kind(ExprKind::Name(n.clone())));
        match a.guard.take() {
            Some(g) => {
                let value = kind(ExprKind::Walrus { name: Ident { name: n, span }, value: Box::new(new) });
                let bound = crate::decorate::call(crate::decorate::name(BOUND, span), vec![value], span);
                let all = ExprKind::And(Box::new(bound), Box::new(g));
                a.guard = Some(kind(all));
            }
            None => first.push(Stmt { kind: StmtKind::Assign { targets: vec![name], value: new }, span }),
        }
    }
    a.body.splice(0..0, first);
}

fn rename_pattern(p: &mut Pattern, f: &mut dyn FnMut(&mut Ident)) {
    match &mut p.kind {
        PatternKind::Name(n) | PatternKind::Rest(Some(n)) => f(n),
        PatternKind::Variant { args: Some(ps), .. } | PatternKind::Tuple(ps) | PatternKind::List(ps) | PatternKind::Or(ps) => {
            ps.iter_mut().for_each(|p| rename_pattern(p, f))
        }
        PatternKind::Field(_, p) => rename_pattern(p, f),
        PatternKind::As(p, n) => {
            rename_pattern(p, f);
            f(n);
        }
        PatternKind::Dict(ps) => ps.iter_mut().for_each(|p| rename_pattern(&mut p.1, f)),
        _ => {}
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

/// Finds the loops and cases after which `name` may be read, going through the code backwards.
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
        let mut found = false;
        scan::each_target(t, &mut |n, _| found |= n == self.name);
        found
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
                // Whether the name may be read where the arms before this one do not match.
                let mut behind = live;
                for a in arms.iter().rev() {
                    let own = captures(a).contains(&self.name);
                    let left = live || self.error || (self.stop && breaks(&a.body)) || (self.next && continues(&a.body));
                    if own && (left || (behind && a.guard.is_some())) {
                        self.found.insert(a.span);
                    }
                    let mut values = vec![];
                    a.patterns.iter().for_each(|p| scan::pattern_values(p, &mut values));
                    let here = self.block(&a.body, live) || a.guard.as_ref().is_some_and(|g| self.reads(g));
                    behind |= (here && !own) || values.into_iter().any(|e| self.reads(e));
                }
                behind || self.reads(subject)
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
            StmtKind::Func(f) => {
                let asks = || scan::mentions_any(&f.params, &f.body, &|n| n == self.name) && scan::unbound_names(&f.params, &f.body).iter().any(|n| n.0 == self.name);
                live || asks()
            }
            _ => live || scan::stmt_exprs(s).any(|e| self.reads(e)),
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
    leaves(b, &|s| matches!(s, StmtKind::Break))
}

fn continues(b: &Block) -> bool {
    leaves(b, &|s| matches!(s, StmtKind::Continue))
}

/// The block has such a statement that belongs to the loop around it.
fn leaves(b: &Block, is: &dyn Fn(&StmtKind) -> bool) -> bool {
    b.iter().any(|s| match &s.kind {
        k if is(k) => true,
        StmtKind::While { orelse, .. } | StmtKind::For { orelse, .. } => orelse.as_ref().is_some_and(|b| leaves(b, is)),
        _ => scan::child_blocks(s).any(|b| leaves(b, is)),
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
