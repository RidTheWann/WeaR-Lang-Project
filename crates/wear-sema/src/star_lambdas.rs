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

pub fn module(b: &mut Block) {
    block(b, &mut 0);
}

fn block(b: &mut Block, count: &mut usize) {
    let mut out = Vec::with_capacity(b.len());
    for mut s in std::mem::take(b) {
        let mut first = vec![];
        exprs_mut(&mut s, &mut |e| expr(e, &mut first, count));
        match &mut s.kind {
            StmtKind::Func(f) => function(Rc::make_mut(f), &mut first, count),
            StmtKind::Class(c) => {
                let c = Rc::make_mut(c);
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

fn function(f: &mut FuncDef, first: &mut Block, count: &mut usize) {
    f.params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|e| expr(e, first, count));
    block(&mut f.body, count);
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
fn within(e: &mut Expr) -> bool {
    if matches!(e.kind, ExprKind::ListComp { .. } | ExprKind::SetComp { .. } | ExprKind::DictComp { .. } | ExprKind::GenExp { .. }) {
        return false;
    }
    let mut found = matches!(&e.kind, ExprKind::Lambda { params, .. } if has_star(params));
    parts_mut(e, &mut |x| found = found || within(x));
    found
}

fn expr(e: &mut Expr, first: &mut Block, count: &mut usize) {
    if !within(e) {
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
    block(&mut body, count);
    *count += 1;
    let own = format!("lambda{MARK}{count}");
    let def = FuncDef {
        name: ident(&*own, span),
        generics: vec![],
        params: std::mem::take(params),
        ret: None,
        body,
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
