//! `pairs = zip(a, b)` with a `next(pairs)` somewhere. As a value `zip(a, b)` is a list, but the program goes through
//! this one step by step:
//!
//! ```text
//! pairs = zip(a, b)      =>    pairs = iter(zip(a, b))
//! first = next(pairs)          first = next(pairs)
//! ```

use crate::decorate::{call, each_block, name, rewrite_all};
use crate::scan::Name;
use wear_syntax::map::HashSet;
use wear_syntax::ast::*;

/// Functions that give an iterator in Python and a list here.
const LISTS: [&str; 5] = ["zip", "map", "filter", "enumerate", "reversed"];

pub fn module(body: &mut Block) {
    if crate::kinds::defines(body, "next") || crate::kinds::defines(body, "iter") {
        return;
    }
    let mut stepped = HashSet::default();
    rewrite_all(body, &mut |e| {
        if let ExprKind::Call { callee, args } = &e.kind {
            if matches!(&callee.kind, ExprKind::Name(n) if &**n == "next") {
                stepped.extend(args.first().and_then(|a| place(&a.value)));
            }
        }
    });
    if stepped.is_empty() {
        return;
    }
    let own: Vec<&str> = LISTS.into_iter().filter(|f| crate::kinds::defines(body, f)).collect();
    each_block(body, &mut |b| wrap(b, &stepped, &own));
}

/// `it` or the `it` of `self.it`
fn place(e: &Expr) -> Option<Name> {
    match &e.kind {
        ExprKind::Name(n) => Some(n.clone()),
        ExprKind::Attr { name, .. } => Some(name.name.clone()),
        _ => None,
    }
}

/// Makes iterators of the lists that are kept under one of the names.
fn wrap(b: &mut Block, stepped: &HashSet<Name>, own: &[&str]) {
    for s in b {
        let (target, value) = match &mut s.kind {
            StmtKind::Assign { targets, value } if targets.len() == 1 => (&targets[0], Some(value)),
            StmtKind::Decl { target, value, ty: None, .. } => (&*target, value.as_mut()),
            _ => continue,
        };
        let Some(value) = value.filter(|_| place(target).is_some_and(|n| stepped.contains(&n))) else { continue };
        let is_list = matches!(&value.kind, ExprKind::Call { callee, .. }
            if matches!(&callee.kind, ExprKind::Name(n) if LISTS.contains(&&**n) && !own.contains(&&**n)));
        if is_list {
            let span = value.span;
            let list = std::mem::replace(value, Expr { kind: ExprKind::None, span });
            *value = call(name("iter", span), vec![list], span);
        }
    }
}
