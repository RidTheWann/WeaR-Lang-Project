//! Python's ways to write types that the parser reads as values: `Grid = List[List[int]]`,
//! `Number = Union[int, float]`, `Symbol = str`, `UserId = NewType("UserId", int)`. Such an
//! assignment at the top level of a file becomes a type alias.

use crate::scan;
use std::collections::{HashMap, HashSet};
use wear_syntax::ast::*;

/// Names that take types in brackets.
const GENERIC: &[&str] = &[
    "list", "dict", "set", "tuple", "List", "Dict", "Set", "Tuple", "Optional", "Union", "Callable", "Iterable", "Iterator", "Generator",
    "Sequence", "Mapping",
];

const BASIC: &[&str] = &["int", "float", "str", "bool"];

pub fn aliases(body: &mut Block) {
    let mut types: HashSet<&str> = HashSet::new();
    let mut count: HashMap<&str, usize> = HashMap::new();
    for s in body.iter() {
        match &s.kind {
            StmtKind::Class(c) => drop(types.insert(&c.name.name)),
            StmtKind::Enum(e) => drop(types.insert(&e.name.name)),
            StmtKind::TypeAlias { name, .. } => drop(types.insert(&name.name)),
            StmtKind::Import(Import::From { names, .. }) => {
                types.extend(names.iter().map(|(n, alias)| &*alias.as_ref().unwrap_or(n).name).filter(|n| n.starts_with(char::is_uppercase)));
            }
            _ => {}
        }
        assigned(s, &mut count);
    }
    let mut globals = vec![];
    scan::declared_globals(body, &mut globals);
    let once = |n: &str| count.get(n) == Some(&1) && !globals.iter().any(|g| &*g.name == n);
    let hidden = |n: &str| count.contains_key(n) || types.contains(n);

    let mut found: Vec<(usize, Ident, TypeExpr, Option<Ident>)> = vec![];
    let mut known: HashSet<String> = types.iter().map(|t| t.to_string()).collect();
    for (i, s) in body.iter().enumerate() {
        let StmtKind::Assign { targets, value } = &s.kind else { continue };
        let [Expr { kind: ExprKind::Name(n), span }] = &targets[..] else { continue };
        if !once(n) {
            continue;
        }
        let name = Ident { name: n.clone(), span: *span };
        let same = |n: &str| Some(Ident { name: n.into(), span: value.span });
        let is_type = |n: &str| known.contains(n) || BASIC.contains(&n) && !hidden(n);
        let (ty, also) = match &value.kind {
            // Also a function: `Symbol("x")`.
            ExprKind::Name(of) if is_type(of) => (as_type(value), same(of)),
            ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "NewType") && args.len() == 2 => {
                let of = match &args[1].value.kind {
                    ExprKind::Name(of) if is_type(of) => same(of),
                    _ => None,
                };
                (as_type(&args[1].value), of)
            }
            _ if says_type(value, &|n| is_type(n), &|n| !hidden(n) || types.contains(n)) => (as_type(value), None),
            _ => continue,
        };
        if let Some(ty) = ty {
            known.insert(n.to_string());
            found.push((i, name, ty, also));
        }
    }
    for (i, name, ty, also) in found.into_iter().rev() {
        let span = body[i].span;
        if let Some(target) = also {
            body.insert(i + 1, Stmt { kind: StmtKind::Alias { name: name.clone(), target }, span });
        }
        body[i].kind = StmtKind::TypeAlias { name, generics: vec![], ty };
    }
}

fn assigned<'a>(s: &'a Stmt, count: &mut HashMap<&'a str, usize>) {
    fn target<'a>(e: &'a Expr, count: &mut HashMap<&'a str, usize>) {
        match &e.kind {
            ExprKind::Name(n) => *count.entry(n).or_default() += 1,
            ExprKind::Tuple(xs) | ExprKind::List(xs) => xs.iter().for_each(|x| target(x, count)),
            ExprKind::Star(x) => target(x, count),
            _ => {}
        }
    }
    match &s.kind {
        StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| target(t, count)),
        StmtKind::AugAssign { target: t, .. } | StmtKind::Decl { target: t, .. } | StmtKind::For { target: t, .. } => target(t, count),
        _ => {}
    }
    if !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) {
        scan::child_blocks(s).into_iter().flatten().for_each(|s| assigned(s, count));
    }
}

/// The value can only be meant as a type: `list[int]`, `Node | None`.
fn says_type(e: &Expr, is_type: &dyn Fn(&str) -> bool, free: &dyn Fn(&str) -> bool) -> bool {
    match &e.kind {
        ExprKind::Index { obj, .. } => match &obj.kind {
            ExprKind::Name(n) => GENERIC.contains(&&**n) && free(n),
            ExprKind::Attr { obj, name, .. } => matches!(&obj.kind, ExprKind::Name(m) if &**m == "typing") && GENERIC.contains(&&*name.name),
            _ => false,
        },
        ExprKind::Binary(BinOp::BitOr, a, b) => {
            let part = |x: &Expr| match &x.kind {
                ExprKind::Name(n) => is_type(n),
                ExprKind::None => true,
                _ => says_type(x, is_type, free),
            };
            part(a) && part(b)
        }
        _ => false,
    }
}

/// Reads an expression as a type.
pub fn as_type(e: &Expr) -> Option<TypeExpr> {
    let name = |n: &str| TypeExprKind::Name { path: vec![Ident { name: n.into(), span: e.span }], args: vec![] };
    let all = |xs: &[Expr]| xs.iter().map(as_type).collect::<Option<Vec<_>>>();
    let kind = match &e.kind {
        ExprKind::Name(n) => name(n),
        ExprKind::None => name("none"),
        ExprKind::Str(s) if !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_') => name(s),
        ExprKind::Attr { obj, name, .. } => {
            let TypeExprKind::Name { mut path, args } = as_type(obj)?.kind else { return None };
            if !args.is_empty() {
                return None;
            }
            path.push(name.clone());
            TypeExprKind::Name { path, args }
        }
        ExprKind::Index { obj, index } => {
            let TypeExprKind::Name { path, .. } = as_type(obj)?.kind else { return None };
            if let (true, ExprKind::Tuple(xs)) = (&*path[path.len() - 1].name == "Callable", &index.kind) {
                let [Expr { kind: ExprKind::List(params), .. }, ret] = &xs[..] else { return None };
                let ret = Some(Box::new(as_type(ret)?));
                return Some(TypeExpr { kind: TypeExprKind::Func { params: all(params)?, ret }, span: e.span });
            }
            let args = match &index.kind {
                // `Stack[(int, str)]` has one argument, a tuple.
                ExprKind::Tuple(xs) if xs.first().is_none_or(|x| x.span.lo == index.span.lo) => all(xs)?,
                _ => vec![as_type(index)?],
            };
            TypeExprKind::Name { path, args }
        }
        ExprKind::Tuple(xs) => TypeExprKind::Tuple(all(xs)?),
        ExprKind::Binary(BinOp::BitOr, a, b) => {
            let mut args = vec![];
            for x in [as_type(a)?, as_type(b)?] {
                match x.kind {
                    TypeExprKind::Name { path, args: more } if &*path[0].name == "Union" => args.extend(more),
                    kind => args.push(TypeExpr { kind, span: x.span }),
                }
            }
            let path = vec![Ident { name: "Union".into(), span: e.span }];
            TypeExprKind::Name { path, args }
        }
        _ => return None,
    };
    Some(TypeExpr { kind, span: e.span })
}
