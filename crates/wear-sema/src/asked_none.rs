//! `m.group(2)` of the library gives "" for a group that took no part, so that the text can be used at once. Where the
//! program asks whether it is none, or shows it, it is none as in Python:
//!
//! ```text
//! unit = m.group(2)                 `m.group(2)` gives a `str?` here
//! if unit is None: unit = "px"
//! ```

use crate::scan::{self, each_child, Name};
use std::collections::HashSet;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// The calls and subscripts of a module whose value is compared with none or shown.
pub fn places(b: &Block, out: &mut HashSet<Span>) {
    scope(b, None, out);
}

/// The code of a module, or the body of a function. `outer`: what the functions around it ask about.
fn scope(b: &Block, outer: Option<&HashSet<Name>>, out: &mut HashSet<Span>) {
    let mut asked = outer.cloned().unwrap_or_default();
    block(b, &mut |e| {
        if let Some(x) = compared(e) {
            if let Some(n) = name_of(x) {
                asked.insert(n.clone());
            }
            place(x, out);
        }
    });
    values(b, &asked, out);
    functions(b, &asked, out);
}

fn functions(b: &Block, asked: &HashSet<Name>, out: &mut HashSet<Span>) {
    for s in b {
        match &s.kind {
            StmtKind::Func(f) => scope(&f.body, Some(asked), out),
            StmtKind::Class(c) => c.methods.iter().for_each(|m| scope(&m.body, None, out)),
            StmtKind::Extend(c) => c.methods.iter().for_each(|m| scope(&m.body, None, out)),
            _ => scan::child_blocks(s).into_iter().for_each(|b| functions(b, asked, out)),
        }
    }
}

/// Every expression of the block, without those of the functions in it.
fn block(b: &Block, f: &mut dyn FnMut(&Expr)) {
    fn expr(e: &Expr, f: &mut dyn FnMut(&Expr)) {
        f(e);
        if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &e.kind {
            block(b, f);
        }
        each_child(e, &mut |c| expr(c, f));
    }
    for s in b {
        scan::stmt_exprs(s).into_iter().for_each(|e| expr(e, f));
        scan::child_blocks(s).into_iter().for_each(|b| block(b, f));
    }
}

/// `x` in `x is None` and `x != None`
fn compared(e: &Expr) -> Option<&Expr> {
    match &e.kind {
        ExprKind::Compare(x, rest) => match &rest[..] {
            [(CmpOp::Is | CmpOp::IsNot | CmpOp::Eq | CmpOp::Ne, Expr { kind: ExprKind::None, .. })] => Some(x),
            _ => None,
        },
        _ => None,
    }
}

fn name_of(e: &Expr) -> Option<&Name> {
    match &e.kind {
        ExprKind::Name(n) => Some(n),
        ExprKind::Walrus { name, .. } => Some(&name.name),
        _ => None,
    }
}

fn place(e: &Expr, out: &mut HashSet<Span>) {
    match &e.kind {
        ExprKind::Call { .. } | ExprKind::Index { .. } => {
            out.insert(e.span);
        }
        ExprKind::Walrus { value, .. } => place(value, out),
        _ => {}
    }
}

fn values(b: &Block, asked: &HashSet<Name>, out: &mut HashSet<Span>) {
    for s in b {
        if let StmtKind::Assign { targets, value } = &s.kind {
            for t in targets {
                given(t, value, asked, out);
            }
        }
        scan::child_blocks(s).into_iter().for_each(|b| values(b, asked, out));
    }
    block(b, &mut |e| match &e.kind {
        ExprKind::Walrus { name, value } if asked.contains(&name.name) => place(value, out),
        ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Name(n) if matches!(&**n, "print" | "repr" | "str")) => {
            args.iter().for_each(|a| place(&a.value, out));
        }
        ExprKind::FString(parts) => parts.iter().for_each(|p| {
            if let FPart::Expr { expr, .. } | FPart::Computed { expr, .. } = p {
                place(expr, out);
            }
        }),
        _ => {}
    });
}

/// `key, unit = m.group(1), m.group(2)`
fn given(target: &Expr, value: &Expr, asked: &HashSet<Name>, out: &mut HashSet<Span>) {
    match (&target.kind, &value.kind) {
        (ExprKind::Name(n), _) if asked.contains(n) => place(value, out),
        (ExprKind::Tuple(ts) | ExprKind::List(ts), ExprKind::Tuple(vs) | ExprKind::List(vs)) if ts.len() == vs.len() => {
            ts.iter().zip(vs).for_each(|(t, v)| given(t, v, asked, out));
        }
        _ => {}
    }
}
