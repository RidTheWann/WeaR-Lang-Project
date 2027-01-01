//! `D = Decimal` at the top level of a file gives a class a second name, provided that `D` gets no
//! other value. It becomes `from decimal import Decimal as D`, for a class of the same file `alias`.

use super::*;
use crate::modules::PRELUDE;

pub fn second_names(mods: &[Parsed], body: &mut Block, imports: &mut HashMap<Span, ModId>) {
    for at in 0..body.len() {
        let StmtKind::Assign { targets, value } = &body[at].kind else { continue };
        let [Expr { kind: ExprKind::Name(n), span }] = &targets[..] else { continue };
        let own = |c: &Name| body.iter().any(|s| defines(s, c));
        let (class, module) = match &value.kind {
            ExprKind::Name(c) if own(c) => (ident(c.clone(), value.span), None),
            ExprKind::Name(c) => match imported_class(mods, body, imports, c) {
                Some((real, m)) => (ident(real, value.span), Some(m)),
                None => continue,
            },
            ExprKind::Attr { obj, name, optional: false } => match &obj.kind {
                ExprKind::Name(m) => match module_named(body, imports, m) {
                    Some(m) if is_class(&mods[m.0 as usize], &name.name) => (name.clone(), Some(m)),
                    _ => continue,
                },
                _ => continue,
            },
            _ => continue,
        };
        let second = ident(n.clone(), *span);
        let n = n.clone();
        if !is_only_value(body, at, &n) {
            continue;
        }
        let at_span = body[at].span;
        body[at].kind = match module {
            None => StmtKind::Alias { name: second, target: class },
            Some(m) => {
                imports.insert(at_span, m);
                let path = vec![ident(mods[m.0 as usize].name.as_str(), class.span)];
                StmtKind::Import(Import::From { path, names: vec![(class, Some(second))] })
            }
        };
    }
}

fn defines(s: &Stmt, n: &Name) -> bool {
    match &s.kind {
        StmtKind::Class(c) => c.name.name == *n,
        StmtKind::Enum(e) => e.name.name == *n,
        _ => false,
    }
}

fn is_class(m: &Parsed, n: &Name) -> bool {
    m.ast.body.iter().any(|s| match &s.kind {
        StmtKind::Alias { name, target } => name.name == *n && target.name != *n && is_class(m, &target.name),
        _ => defines(s, n),
    })
}

/// The class that the name `n` stands for after the imports, and where it is defined.
fn imported_class(mods: &[Parsed], body: &Block, imports: &HashMap<Span, ModId>, n: &Name) -> Option<(Name, ModId)> {
    let mut found = Some((n.clone(), PRELUDE));
    for s in body {
        match &s.kind {
            StmtKind::Import(i) => {
                let Some(&m) = imports.get(&s.span) else { continue };
                match i {
                    Import::From { names, .. } if !names.is_empty() => {
                        if let Some((real, _)) = names.iter().find(|(real, alias)| alias.as_ref().unwrap_or(real).name == *n) {
                            found = Some((real.name.clone(), m));
                        }
                    }
                    Import::Module { .. } => {}
                    _ if is_class(&mods[m.0 as usize], n) => found = Some((n.clone(), m)),
                    _ => {}
                }
            }
            StmtKind::Func(f) if f.name.name == *n => return None,
            _ => {}
        }
    }
    found.filter(|(real, m)| is_class(&mods[m.0 as usize], real) && !scan::plain_locals(body, &[], true).contains_key(n))
}

fn module_named(body: &Block, imports: &HashMap<Span, ModId>, n: &Name) -> Option<ModId> {
    body.iter().find_map(|s| match &s.kind {
        StmtKind::Import(Import::Module { path, alias }) if alias.as_ref().or(path.last()).is_some_and(|p| p.name == *n) => {
            imports.get(&s.span).copied()
        }
        _ => None,
    })
}

/// No other statement than `body[at]` gives `n` a value.
fn is_only_value(body: &mut Block, at: usize, n: &Name) -> bool {
    let kind = std::mem::replace(&mut body[at].kind, StmtKind::Pass);
    let mut globals = vec![];
    scan::declared_globals(body, &mut globals);
    let other = globals.iter().any(|g| g.name == *n)
        || scan::plain_locals(body, &[], true).contains_key(n)
        || scan::lambda_writes(body).contains(n)
        || body.iter().any(|s| defines(s, n) || matches!(&s.kind, StmtKind::Func(f) if f.name.name == *n));
    body[at].kind = kind;
    !other
}
