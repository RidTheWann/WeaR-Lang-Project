//! Defaults of fields that never end: `class Node: next = Node()`. Every new object evaluates them, so
//! a node would make another node, which makes one more. Only what surely runs counts, not the body of
//! a lambda or a branch of `a if c else b`.

use crate::decls::Decls;
use crate::modules::ModId;
use crate::scan::{each_child, Name};
use crate::ty::DeclId;
use std::borrow::Cow;
use wear_syntax::map::HashSet;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

/// The default of a field in the objects of a class.
struct Default<'a> {
    class: DeclId,
    field: Name,
    value: &'a Expr,
}

/// Reports such defaults and returns where they are.
pub fn endless(d: &Decls, diags: &mut Vec<Diag>) -> HashSet<Span> {
    let mut found = HashSet::default();
    for i in 0..d.types.len() {
        for x in defaults(d, DeclId(i as u32)) {
            if found.contains(&x.value.span) {
                continue;
            }
            let Some(made) = comes_back(d, &x, &found) else { continue };
            found.insert(x.value.span);
            let (class, made, f) = (&d.ty(x.class).name, &d.ty(made).name, &x.field);
            diags.push(
                Diag::error(
                    x.value.span,
                    format!("the default of `{f}` never ends: every new `{class}` would make another `{class}`"),
                    format!("nilai awal `{f}` tidak pernah selesai: setiap `{class}` baru membuat `{class}` lagi"),
                )
                .help(
                    format!("start with nothing, as in `{f}: {made}? = none`; if the line does not belong to the class, indent it less"),
                    format!("mulai tanpa nilai, misalnya `{f}: {made}? = none`; kalau baris ini bukan bagian dari kelas, kurangi indentasinya"),
                ),
            );
        }
    }
    found
}

/// If evaluating `x` leads to `x` again: the class of the object that `x` itself makes.
fn comes_back(d: &Decls, x: &Default, found: &HashSet<Span>) -> Option<DeclId> {
    let mut seen: Vec<(DeclId, Name)> = vec![];
    // Defaults to look into, with the object of `x` that needs them.
    let mut todo: Vec<(DeclId, &Expr, Option<DeclId>)> = vec![(x.class, x.value, None)];
    while let Some((class, e, first)) = todo.pop() {
        let mut made = vec![];
        surely(e, &mut |c| made.extend(makes(d, owner_module(d, class, e), c)));
        for (class, args) in made {
            let first = first.unwrap_or(class);
            for y in defaults(d, class) {
                let key = (y.class, y.field.clone());
                if found.contains(&y.value.span) || seen.contains(&key) || gives(d, class, args, &y.field) {
                    continue;
                }
                if y.class == x.class && y.field == x.field {
                    return Some(first);
                }
                seen.push(key);
                todo.push((class, y.value, Some(first)));
            }
        }
    }
    None
}

/// The module of the class at or above `class` whose body has the default `e`.
fn owner_module(d: &Decls, class: DeclId, e: &Expr) -> ModId {
    let mut line = std::iter::successors(Some(class), |c| d.ty(*c).base_decl).map(|c| d.ty(c));
    line.find(|t| t.span.file == e.span.file).map_or(d.ty(class).module, |t| t.module)
}

/// All defaults that a new object of `class` evaluates, inherited ones first.
fn defaults<'a>(d: &Decls<'a>, class: DeclId) -> Vec<Default<'a>> {
    let line: Vec<DeclId> = std::iter::successors(Some(class), |c| d.ty(*c).base_decl).take(d.types.len()).collect();
    let fields = line.iter().rev().flat_map(|c| &d.ty(*c).fields);
    let value = |name: &Name, own| d.new_default(class, name).map(|n| n.1).or(own);
    fields.filter_map(|f| Some(Default { class, field: f.name.clone(), value: value(&f.name, f.default)? })).collect()
}

/// The class of which the call `e` creates an object.
fn makes<'e>(d: &Decls, m: ModId, e: &'e Expr) -> Option<(DeclId, &'e [Arg])> {
    let ExprKind::Call { callee, args } = &e.kind else { return None };
    let name = match &callee.kind {
        // `Node[int]()`
        ExprKind::Index { obj, .. } => obj,
        _ => callee,
    };
    let entry = match &name.kind {
        ExprKind::Name(n) => d.lookup(m, n)?,
        ExprKind::Attr { obj, name, optional: false } => match &obj.kind {
            ExprKind::Name(n) => Cow::Owned(d.lookup(m, n)?.member(d, &name.name)?),
            _ => return None,
        },
        _ => return None,
    };
    entry.ty.filter(|_| entry.funcs.is_empty()).map(|t| (t, &args[..]))
}

/// The arguments may replace the default of `field`.
fn gives(d: &Decls, class: DeclId, args: &[Arg], field: &Name) -> bool {
    // An `__init__` of the program runs after the defaults. That of a data class takes the fields.
    let names: Vec<Name> = match d.find_method(class, "__init__").map(|(_, fs)| d.func(fs[0]).def) {
        Some(def) if def.span != def.name.span => return false,
        Some(def) => def.params.iter().skip(1).map(|p| p.name.name.clone()).collect(),
        None => {
            let line: Vec<DeclId> = std::iter::successors(Some(class), |c| d.ty(*c).base_decl).take(d.types.len()).collect();
            line.iter().rev().flat_map(|c| &d.ty(*c).fields).map(|f| f.name.clone()).collect()
        }
    };
    let open = |a: &Arg| matches!(a.value.kind, ExprKind::Star(_)) || a.name.as_ref().is_some_and(|n| n.name.starts_with('*'));
    let by_place = args.iter().filter(|a| a.name.is_none()).count();
    args.iter().any(|a| open(a) || a.name.as_ref().is_some_and(|n| n.name == *field)) || names.iter().take(by_place).any(|n| n == field)
}

/// The parts of an expression that are evaluated in any case.
fn surely<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Expr)) {
    f(e);
    match &e.kind {
        ExprKind::Lambda { .. } => {}
        ExprKind::And(a, _) | ExprKind::Or(a, _) | ExprKind::Coalesce(a, _) | ExprKind::Cond { cond: a, .. } | ExprKind::Compare(a, _) => surely(a, f),
        ExprKind::ListComp { clauses, .. } | ExprKind::SetComp { clauses, .. } | ExprKind::DictComp { clauses, .. } | ExprKind::GenExp { clauses, .. } => {
            if let Some(CompClause::For { iter, .. }) = clauses.first() {
                surely(iter, f);
            }
        }
        _ => each_child(e, &mut |x| surely(x, f)),
    }
}
