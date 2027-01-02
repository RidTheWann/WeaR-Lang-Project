//! `lambda *args, **options: ...`: a function with a name of its own, right in front of the statement that has the lambda:
//!
//! ```text
//! bus.on("saved", lambda *a: print(a))     =>     def lambda1(*a): return print(a)
//!                                                 bus.on("saved", lambda1)
//! ```

use crate::decorate::{blocks_mut, exprs_mut, ident, name, parts_mut, stmt};
use crate::rebind::MARK;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::marks::{Mark, Marks};

pub fn module(b: &mut Block) {
    if Marks::of(b).has(Mark::LAMBDA) {
        block(b, &mut Names { count: &mut 0, before: "", wanted: has_star, top: true });
    }
}

/// The same for `lambda x, y=2: x + y`, for a program that calls it with one value and with two. False: there is none.
pub fn with_defaults(b: &mut Block, count: &mut usize) -> bool {
    let first = *count;
    let wanted = |ps: &[Param]| ps.iter().any(|p| p.default.is_some());
    block(b, &mut Names { count, before: "0", wanted, top: true });
    *count > first
}

struct Names<'a> {
    count: &'a mut usize,
    /// Stands in front of the number.
    before: &'static str,
    wanted: fn(&[Param]) -> bool,
    /// Not inside a function
    top: bool,
}

fn block(b: &mut Block, count: &mut Names) {
    let mut out = Vec::with_capacity(b.len());
    for mut s in std::mem::take(b) {
        let mut first = vec![];
        exprs_mut(&mut s, &mut |e| expr(e, &mut first, count));
        match &mut s.kind {
            StmtKind::Func(f) => function(Rc::make_mut(f), &mut first, count),
            StmtKind::Class(c) => {
                let c = Rc::make_mut(c);
                c.decorators.iter_mut().for_each(|d| expr(&mut d.expr, &mut first, count));
                c.fields.iter_mut().filter_map(|f| f.default.as_mut()).for_each(|e| expr(e, &mut first, count));
                c.methods.iter_mut().for_each(|m| function(Rc::make_mut(m), &mut first, count));
            }
            _ => blocks_mut(&mut s, &mut |b| block(b, count)),
        }
        out.append(&mut first);
        out.push(s);
    }
    *b = out;
}

fn function(f: &mut FuncDef, first: &mut Block, count: &mut Names) {
    // `@timed(log=lambda *a: seen.append(a))`
    f.decorators.iter_mut().for_each(|d| expr(&mut d.expr, first, count));
    f.params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|e| expr(e, first, count));
    if f.body.marks().has(Mark::LAMBDA) {
        let top = std::mem::replace(&mut count.top, false);
        block(&mut f.body, count);
        count.top = top;
    }
}

/// The name that the program shows for a function.
pub fn shown(name: &str) -> &str {
    match name.split(MARK).next() {
        Some("lambda") => "<lambda>",
        own => own.unwrap_or(name),
    }
}

fn has_star(ps: &[Param]) -> bool {
    ps.iter().any(|p| p.star || p.rest || p.named)
}

/// Such a lambda stands in the expression, but not behind `for`, whose variables it could use.
fn within(e: &mut Expr, wanted: fn(&[Param]) -> bool) -> bool {
    if matches!(e.kind, ExprKind::ListComp { .. } | ExprKind::SetComp { .. } | ExprKind::DictComp { .. } | ExprKind::GenExp { .. }) {
        return false;
    }
    let mut found = matches!(&e.kind, ExprKind::Lambda { params, .. } if wanted(params));
    parts_mut(e, &mut |x| found = found || within(x, wanted));
    found
}

fn expr(e: &mut Expr, first: &mut Block, count: &mut Names) {
    if !within(e, count.wanted) {
        if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &mut e.kind {
            block(Rc::make_mut(b), count);
        }
        return;
    }
    let span = e.span;
    let ExprKind::Lambda { params, body } = &mut e.kind else { return parts_mut(e, &mut |x| expr(x, first, count)) };
    params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|e| expr(e, first, count));
    let mut body = match body {
        LambdaBody::Expr(x) => vec![stmt(StmtKind::Return(Some((**x).clone())), x.span)],
        LambdaBody::Block(b) => (**b).clone(),
    };
    let top = std::mem::replace(&mut count.top, false);
    block(&mut body, count);
    count.top = top;
    *count.count += 1;
    let own = format!("lambda{MARK}{}{}", count.before, count.count);
    if count.top && !count.before.is_empty() {
        params.iter_mut().for_each(|p| crate::lasting::keep(p, &own, first));
    }
    let def = FuncDef {
        name: ident(&*own, span),
        generics: vec![],
        params: std::mem::take(params),
        ret: None,
        body: body.into(),
        export: false,
        decorators: vec![],
        cls: None,
        is_async: false,
        doc: None,
        span,
    };
    first.push(stmt(StmtKind::Func(Rc::new(def)), span));
    *e = name(&own, span);
}
