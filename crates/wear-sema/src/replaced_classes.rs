//! A decorator that gives something else for a class, mostly a function that makes one object:
//!
//! ```text
//! @singleton
//! class Config: ...
//! ```
//!
//! becomes `class Config: ...` and `Config@given = singleton(Config)`. Behind that the name stands for the new value in
//! every expression of the module; as a type it is still the class.

use crate::decorate::{call, name, rewrite_all, stmt};
use crate::scan::Name;
use wear_syntax::ast::*;

fn given(class: &str) -> String {
    format!("{class}@given")
}

pub fn replace(d: &Decorator, class: &Ident) -> Stmt {
    // `uses` leaves this name alone.
    let value = call(d.expr.clone(), vec![name(&class.name, d.span)], d.span);
    stmt(StmtKind::Assign { targets: vec![name(&given(&class.name), d.span)], value }, d.span)
}

pub fn uses(body: &mut Block, classes: &[Name]) {
    if classes.is_empty() {
        return;
    }
    let mut own = vec![];
    for s in body.iter() {
        if let StmtKind::Assign { targets, .. } = &s.kind {
            if matches!(&targets[..], [Expr { kind: ExprKind::Name(n), .. }] if classes.iter().any(|c| **n == *given(c))) {
                own.push(s.span);
            }
        }
    }
    // `isinstance(x, Config)` asks for the class.
    let mut kinds = vec![];
    rewrite_all(body, &mut |e| {
        if let ExprKind::Call { callee, args } = &e.kind {
            let n = if let ExprKind::Name(n) = &callee.kind { &**n } else { "" };
            match (n, &args[..]) {
                ("isinstance" | "issubclass", [_, k]) => kinds.push(k.value.span),
                ("super", [c, _]) => kinds.push(c.value.span),
                _ => {}
            }
        }
        let inside = |spans: &[wear_syntax::source::Span]| spans.iter().any(|s| s.file == e.span.file && s.lo <= e.span.lo && e.span.hi <= s.hi);
        if let ExprKind::Name(n) = &mut e.kind {
            if classes.contains(n) && !inside(&own) && !inside(&kinds) {
                *n = given(n).into();
            }
        }
    });
}
