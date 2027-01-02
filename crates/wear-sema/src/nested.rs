//! Classes and imports inside functions, and expressions that are written for their effect only.
//!
//! An import belongs to the whole file. A class that uses no variables of the function around it means the same at the top level of the
//! file, so it moves there. `f(x) if ok else None` as a statement is an `if`, and
//! `[f(x) for x in xs]` a loop.

use crate::scan::{self, Name};
use wear_syntax::map::HashSet;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::marks::Mark;
use wear_syntax::source::Span;

/// Marks a class whose values are computed by a call of [`BODY`].
pub const INNER: &str = "__inner";
pub const BODY: &str = "__class_body";

pub fn is_inner(c: &ClassDef) -> bool {
    c.decorators.iter().any(|d| matches!(&d.expr.kind, ExprKind::Name(n) if &**n == INNER))
}

pub fn module(body: &mut Block) {
    let mut taken: HashSet<Name> = scan::plain_locals(body, &[], true).into_keys().collect();
    for s in body.iter() {
        match &s.kind {
            StmtKind::Func(f) => taken.insert(f.name.name.clone()),
            StmtKind::Class(c) => taken.insert(c.name.name.clone()),
            StmtKind::Enum(c) => taken.insert(c.name.name.clone()),
            _ => continue,
        };
    }
    let mut out = vec![];
    for s in body.iter_mut() {
        inside(s, &HashSet::default(), &mut taken, &mut out);
    }
    let (imports, classes): (Vec<_>, Vec<_>) = out.into_iter().partition(|s| matches!(s.kind, StmtKind::Import(_)));
    body.splice(0..0, imports);
    body.extend(classes);
}

/// `vars`: variables of the functions around the statement.
fn inside(s: &mut Stmt, vars: &HashSet<Name>, taken: &mut HashSet<Name>, out: &mut Block) {
    effect(s);
    let mut func = |f: &mut Rc<FuncDef>| {
        if !f.body.marks().has(Mark::TYPE | Mark::IMPORT | Mark::EFFECT) || !f.body.iter().any(wanted) {
            return;
        }
        let f = Rc::make_mut(f);
        let mut vars = vars.clone();
        let params: Vec<Name> = f.params.iter().map(|p| p.name.name.clone()).collect();
        vars.extend(scan::plain_locals(&f.body, &params, false).into_keys());
        vars.extend(params);
        for s in &f.body {
            if let StmtKind::Func(g) = &s.kind {
                vars.insert(g.name.name.clone());
            }
        }
        block(&mut f.body, &vars, taken, out);
    };
    match &mut s.kind {
        StmtKind::Func(f) => func(f),
        StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(func),
        StmtKind::Enum(c) => Rc::make_mut(c).methods.iter_mut().for_each(func),
        _ => crate::decorate::blocks_mut(s, &mut |b| block(b, vars, taken, out)),
    }
}

fn block(b: &mut Block, vars: &HashSet<Name>, taken: &mut HashSet<Name>, out: &mut Block) {
    for s in b {
        if matches!(s.kind, StmtKind::Import(_)) {
            let pass = Stmt { kind: StmtKind::Pass, span: s.span };
            out.push(std::mem::replace(s, pass));
            continue;
        }
        let name = match &s.kind {
            StmtKind::Class(c) => Some(&c.name.name),
            StmtKind::Enum(c) => Some(&c.name.name),
            _ => None,
        };
        if let Some(n) = name.filter(|n| !taken.contains(*n) && !uses_any(s, vars)) {
            taken.insert(n.clone());
            let here = Stmt { kind: define(s), span: s.span };
            let mut class = std::mem::replace(s, here);
            inside(&mut class, vars, taken, out);
            out.push(class);
        } else {
            inside(s, vars, taken, out);
        }
    }
}

/// What stays where the class stood: `__class_body(C)` computes the values in its body, as Python does here, each
/// time this line is reached.
fn define(s: &mut Stmt) -> StmtKind {
    let StmtKind::Class(c) = &mut s.kind else { return StmtKind::Pass };
    if c.fields.iter().all(|f| f.default.is_none()) && c.consts.is_empty() && c.base.is_none() {
        return StmtKind::Pass;
    }
    let (class, at) = (c.name.clone(), c.name.span);
    Rc::make_mut(c).decorators.push(Decorator { expr: crate::decorate::name(INNER, at), span: at });
    StmtKind::Expr(crate::decorate::call(crate::decorate::name(BODY, at), vec![crate::decorate::name(&class.name, at)], at))
}

/// There is something to do in this statement.
fn wanted(s: &Stmt) -> bool {
    match &s.kind {
        StmtKind::Class(_) | StmtKind::Enum(_) | StmtKind::Import(_) => true,
        StmtKind::Func(f) => f.body.iter().any(wanted),
        StmtKind::Expr(e) => matches!(e.kind, ExprKind::Cond { .. } | ExprKind::ListComp { .. }),
        _ => scan::child_blocks(s).flatten().any(wanted),
    }
}

/// The class reads or changes one of the variables.
fn uses_any(s: &Stmt, vars: &HashSet<Name>) -> bool {
    let (methods, exprs): (&[Rc<FuncDef>], Vec<&Expr>) = match &s.kind {
        StmtKind::Class(c) => (&c.methods, c.fields.iter().filter_map(|f| f.default.as_ref()).chain(c.consts.iter().map(|c| &c.2)).collect()),
        StmtKind::Enum(c) => (&c.methods, vec![]),
        _ => return true,
    };
    let value = |e: &&Expr| {
        let s = Stmt { kind: StmtKind::Expr((*e).clone()), span: e.span };
        vars.iter().any(|v| scan::mentions_name(&s, v))
    };
    exprs.iter().any(value) || methods.iter().any(|m| scan::unbound_names(&m.params, &m.body).iter().any(|n| vars.contains(&n.0)))
}

fn effect(s: &mut Stmt) {
    let span = s.span;
    let StmtKind::Expr(e) = &mut s.kind else { return };
    match std::mem::replace(&mut e.kind, ExprKind::None) {
        ExprKind::Cond { cond, then, other } => {
            s.kind = StmtKind::If { branches: vec![(*cond, vec![run(*then, span)])], orelse: Some(vec![run(*other, span)]) };
        }
        ExprKind::ListComp { elt, clauses } if matches!(elt.kind, ExprKind::Call { .. }) => {
            *s = clauses.into_iter().rev().fold(run(*elt, span), |inner, c| {
                let kind = match c {
                    CompClause::For { target, iter } => StmtKind::For { target, iter, body: vec![inner], orelse: None },
                    CompClause::If(cond) => StmtKind::If { branches: vec![(cond, vec![inner])], orelse: None },
                };
                Stmt { kind, span }
            });
        }
        kind => e.kind = kind,
    }
}

fn run(e: Expr, span: Span) -> Stmt {
    let mut s = match e.kind {
        ExprKind::None => Stmt { kind: StmtKind::Pass, span },
        _ => Stmt { span: e.span, kind: StmtKind::Expr(e) },
    };
    effect(&mut s);
    s
}
