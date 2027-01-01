//! `lambda *args, **options: ...`: a function with a name of its own, right in front of the statement that has the lambda:
//!
//! ```text
//! bus.on("saved", lambda *a: print(a))     =>     def lambda1(*a): return print(a)
//!                                                 bus.on("saved", lambda1)
//! ```

use crate::decorate::{blocks_mut, exprs_mut, ident, name, param, parts_mut, stmt};
use crate::rebind::MARK;
use crate::scan::Name;
use std::rc::Rc;
use wear_syntax::ast::*;

pub fn module(b: &mut Block) {
    let names = partial_names(b);
    if names.iter().any(|n| n.is_some()) {
        let mut count = 0;
        crate::decorate::rewrite_all(b, &mut |e| partial(e, &names, &mut count));
    }
    block(b, &mut 0);
}

/// What `partial` and `functools` are called here.
fn partial_names(b: &Block) -> [Option<Name>; 2] {
    let mut names = [None, None];
    for s in b {
        match &s.kind {
            StmtKind::Import(Import::Module { path, alias }) if matches!(&path[..], [m] if &*m.name == "functools") => {
                names[1] = Some(alias.as_ref().unwrap_or(&path[0]).name.clone());
            }
            StmtKind::Import(Import::From { path, names: found }) if matches!(&path[..], [m] if &*m.name == "functools") => {
                if let Some((n, alias)) = found.iter().find(|n| &*n.0.name == "partial") {
                    names[0] = Some(alias.as_ref().unwrap_or(n).name.clone());
                }
            }
            _ => {}
        }
    }
    names
}

/// `partial(f, *args)` is `lambda *more, f=f, args=args: f(*args, *more)`: nobody knows how many parameters are left.
fn partial(e: &mut Expr, names: &[Option<Name>; 2], count: &mut usize) {
    let span = e.span;
    // Each element of a comprehension would need a function of its own: see `decorate::partial`.
    if matches!(e.kind, ExprKind::ListComp { .. } | ExprKind::SetComp { .. } | ExprKind::DictComp { .. } | ExprKind::GenExp { .. }) {
        return;
    }
    let ExprKind::Call { callee, args } = &mut e.kind else { return };
    let is_it = match &callee.kind {
        ExprKind::Name(n) => names[0].as_ref() == Some(n),
        ExprKind::Attr { obj, name, .. } => &*name.name == "partial" && matches!(&obj.kind, ExprKind::Name(m) if names[1].as_ref() == Some(m)),
        _ => false,
    };
    let starred = args.iter().skip(1).any(|a| matches!(a.value.kind, ExprKind::Star(_)));
    if !is_it || !starred || args[0].name.is_some() || matches!(args[0].value.kind, ExprKind::Star(_)) {
        return;
    }
    let mut params = vec![Param { star: true, ..param(format!("more{MARK}"), None, span) }];
    let mut keep = |x: Expr| {
        *count += 1;
        let n: Name = format!("given{MARK}{count}").into();
        params.push(Param { default: Some(x), named: true, ..param(n.clone(), None, span) });
        name(&n, span)
    };
    let mut given = std::mem::take(args).into_iter();
    let Some(f) = given.next() else { return };
    let f = keep(f.value);
    let mut whole = vec![];
    for a in given {
        let value = match a.value.kind {
            ExprKind::Star(x) => Expr { kind: ExprKind::Star(Box::new(keep(*x))), span: a.value.span },
            _ => keep(a.value),
        };
        whole.push(Arg { name: a.name, value });
    }
    let more = Expr { kind: ExprKind::Star(Box::new(name(&params[0].name.name, span))), span };
    let at = whole.iter().position(|a| a.name.is_some()).unwrap_or(whole.len());
    whole.insert(at, Arg { name: None, value: more });
    let call = Expr { kind: ExprKind::Call { callee: Box::new(f), args: whole }, span };
    e.kind = ExprKind::Lambda { params, body: LambdaBody::Expr(Box::new(call)) };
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
