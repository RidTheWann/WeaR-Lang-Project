//! `def f(*args)`: `args` is a tuple, as in Python. Inside the compiler the values come as a list,
//! and most functions only go through them. Where the difference shows, `args = tuple(__args)`
//! is put in front of the body.

use crate::scan::{self, Name};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::marks::Mark;
use wear_syntax::source::Span;

/// `map(f, *rows)` takes as many lists as `rows` has: `[f(*c) for c in zip(*rows)]`.
pub fn map_rows(b: &mut Block) {
    crate::decorate::rewrite_all(b, &mut |e| {
        let span = e.span;
        let ExprKind::Call { callee, args } = &e.kind else { return };
        let (ExprKind::Name(n), [f, rows]) = (&callee.kind, &args[..]) else { return };
        if &**n != "map" || f.name.is_some() || !matches!(rows.value.kind, ExprKind::Star(_)) || !matches!(f.value.kind, ExprKind::Name(_) | ExprKind::Attr { .. } | ExprKind::Lambda { .. }) {
            return;
        }
        let name = |n: &str| expr(ExprKind::Name(n.into()), span);
        let one = |value: Expr| vec![Arg { name: None, value }];
        let elt = ExprKind::Call { callee: Box::new(f.value.clone()), args: one(expr(ExprKind::Star(name("__column").into()), span)) };
        let iter = expr(ExprKind::Call { callee: name("zip").into(), args: one(rows.value.clone()) }, span);
        e.kind = ExprKind::ListComp { elt: expr(elt, span).into(), clauses: vec![CompClause::For { target: name("__column"), iter }] };
    });
}

pub fn block(b: &mut Block) {
    for s in b {
        match &mut s.kind {
            StmtKind::Func(f) => function(f),
            StmtKind::Class(c) if c.methods.iter().any(|m| has_star(m)) => Rc::make_mut(c).methods.iter_mut().for_each(function),
            StmtKind::Enum(c) if c.methods.iter().any(|m| has_star(m)) => Rc::make_mut(c).methods.iter_mut().for_each(function),
            _ => {}
        }
        crate::decorate::blocks_mut(s, &mut block);
    }
}

fn has_star(f: &FuncDef) -> bool {
    f.params.iter().any(|p| p.star) || f.body.marks().own.has(Mark::FUNC) && f.body.iter().any(inner)
}

fn inner(s: &Stmt) -> bool {
    match &s.kind {
        StmtKind::Func(f) => has_star(f),
        _ => scan::child_blocks(s).flatten().any(inner),
    }
}

pub fn function(f: &mut Rc<FuncDef>) {
    if !has_star(f) {
        return;
    }
    let f = Rc::make_mut(f);
    if let Some(p) = f.params.iter_mut().find(|p| p.star) {
        let (n, span) = (p.name.name.clone(), p.name.span);
        if shows(&f.body, &n) {
            let hidden: Name = format!("__{n}").into();
            let name = |n: &str| expr(ExprKind::Name(n.into()), span);
            let value = expr(ExprKind::Call { callee: name("tuple").into(), args: vec![Arg { name: None, value: name(&hidden) }] }, span);
            f.body.insert(0, Stmt { kind: StmtKind::Assign { targets: vec![name(&n)], value }, span });
            p.name.name = hidden;
        }
    }
    block(&mut f.body);
}

fn expr(kind: ExprKind, span: Span) -> Expr {
    Expr { kind, span }
}

/// The program can see that `name` is a list. False also if it uses it as one.
fn shows(b: &Block, name: &Name) -> bool {
    let mut u = Uses { name, seen: false, list: false };
    u.block(b);
    u.seen && !u.list
}

struct Uses<'a> {
    name: &'a Name,
    seen: bool,
    list: bool,
}

impl Uses<'_> {
    fn is(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Name(n) if n == self.name)
    }

    fn block(&mut self, b: &Block) {
        for s in b {
            match &s.kind {
                StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| self.target(t)),
                StmtKind::AugAssign { target, .. } | StmtKind::Del(target) => self.target(target),
                StmtKind::For { iter, .. } if self.is(iter) => {}
                StmtKind::Func(f) => self.block(&f.body),
                _ => {}
            }
            let over = matches!(&s.kind, StmtKind::For { iter, .. } if self.is(iter));
            if !over {
                scan::stmt_exprs(s).for_each(|e| self.expr(e));
            }
            scan::child_blocks(s).for_each(|b| self.block(b));
        }
    }

    fn target(&mut self, t: &Expr) {
        self.list |= matches!(&t.kind, ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } if self.is(obj));
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(n) if n == self.name => self.seen = true,
            ExprKind::Attr { obj, name, .. } if self.is(obj) => self.list |= !matches!(&*name.name, "index" | "count"),
            ExprKind::Index { obj, index } if self.is(obj) => self.expr(index),
            ExprKind::Star(x) | ExprKind::Not(x) if self.is(x) => {}
            ExprKind::Call { callee, args } if is_quiet(callee) => {
                for a in args {
                    if !self.is(&a.value) {
                        self.expr(&a.value);
                    }
                }
            }
            ExprKind::ListComp { elt: a, clauses } | ExprKind::SetComp { elt: a, clauses } | ExprKind::GenExp { elt: a, clauses } => {
                self.clauses(clauses);
                self.expr(a);
            }
            ExprKind::DictComp { key, value, clauses } => {
                self.clauses(clauses);
                self.expr(key);
                self.expr(value);
            }
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => self.block(b),
            _ => scan::each_child(e, &mut |c| self.expr(c)),
        }
    }

    fn clauses(&mut self, clauses: &[CompClause]) {
        for c in clauses {
            match c {
                CompClause::For { iter, .. } if self.is(iter) => {}
                CompClause::For { iter: e, .. } | CompClause::If(e) => self.expr(e),
            }
        }
    }
}

/// A function that only reads the elements, or the steps of a generator, see `sends.rs`.
fn is_quiet(callee: &Expr) -> bool {
    match &callee.kind {
        ExprKind::Name(f) => QUIET.contains(&&**f) || f.contains('~'),
        ExprKind::Attr { name, .. } => name.name.contains('~'),
        _ => false,
    }
}

const QUIET: &[&str] = &["len", "sum", "min", "max", "sorted", "list", "tuple", "set", "any", "all", "enumerate", "zip", "map", "filter", "reversed", "iter"];

/// `map("{:02}".format, xs)`, `show = "{}: {}".format`: a lambda with one parameter for each value that the text asks for.
pub fn formats(b: &mut Block) {
    let mut called: Vec<Span> = vec![];
    crate::decorate::rewrite_all(b, &mut |e| {
        if let ExprKind::Call { callee, .. } = &e.kind {
            called.push(callee.span);
        }
        let ExprKind::Attr { obj, name, optional: false } = &e.kind else { return };
        let ExprKind::Str(s) = &obj.kind else { return };
        let Some(n) = values_of(s).filter(|_| &*name.name == "format" && !called.contains(&e.span)) else { return };
        let names: Vec<Name> = (0..n).map(|i| format!("__value{i}").into()).collect();
        let args = names.iter().map(|n| Arg { name: None, value: expr(ExprKind::Name(n.clone()), e.span) }).collect();
        let params = names.iter().map(|n| crate::decorate::param(n.clone(), None, e.span)).collect();
        let text = expr(ExprKind::Call { callee: Box::new(e.clone()), args }, e.span);
        called.push(e.span);
        e.kind = ExprKind::Lambda { params, body: LambdaBody::Expr(Box::new(text)) };
    });
}

/// How many arguments a text for `format` needs; none if it asks for names.
fn values_of(s: &str) -> Option<usize> {
    let (mut next, mut most, mut depth) = (0, 0, 0);
    let mut cs = s.chars().peekable();
    while let Some(c) = cs.next() {
        match c {
            '{' if depth == 0 && cs.peek() == Some(&'{') => drop(cs.next()),
            '{' => {
                depth += 1;
                let mut field = String::new();
                while let Some(d) = cs.peek().filter(|d| !matches!(d, '}' | ':' | '!' | '.' | '[')) {
                    field.push(*d);
                    cs.next();
                }
                let i = if field.is_empty() { next } else { field.parse::<usize>().ok()? };
                next += usize::from(field.is_empty());
                most = most.max(i + 1);
            }
            '}' if depth > 0 => depth -= 1,
            _ => {}
        }
    }
    (most < 20).then_some(most)
}
