//! `re.findall` with several groups gives tuples.
//!
//! How many texts a tuple has must be known when the program is compiled, so the pattern is one that
//! stands in the call, or in `NAME = "..."` or `NAME = re.compile("...")` with one value for that name
//! in the file.
//! `P.findall(s)` then is `[(m[1], m[2]) for m in P.finditer(s)]`.

use crate::decorate::{name, rewrite};
use crate::scan::Name;
use std::collections::HashMap;
use std::rc::Rc;
use wear_syntax::ast::*;

pub fn module(body: &mut Block) {
    if !body.iter().any(|s| matches!(&s.kind, StmtKind::Import(i) if imports_re(i))) {
        return;
    }
    let mut known: HashMap<Name, usize> = HashMap::new();
    collect(body, &mut known);
    let mut f = |e: &mut Expr| findall(e, &known);
    rewrite(body, &mut f);
    for s in body {
        if let StmtKind::Class(c) = &mut s.kind {
            for m in &mut Rc::make_mut(c).methods {
                rewrite(&mut Rc::make_mut(m).body, &mut f);
            }
        }
    }
}

fn imports_re(i: &Import) -> bool {
    matches!(i, Import::Module { path, alias: None } if path.len() == 1 && &*path[0].name == "re")
}

/// The name of a variable or field.
fn last(e: &Expr) -> Option<&Name> {
    match &e.kind {
        ExprKind::Name(n) => Some(n),
        ExprKind::Attr { name, .. } => Some(&name.name),
        _ => None,
    }
}

fn is_re(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Name(n) if &**n == "re")
}

/// `re.VERBOSE` is among the arguments.
fn is_verbose(args: &[Arg]) -> bool {
    fn flag(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Binary(_, a, b) => flag(a) || flag(b),
            ExprKind::Attr { obj, name, .. } => is_re(obj) && matches!(&*name.name, "VERBOSE" | "X"),
            _ => false,
        }
    }
    args.iter().any(|a| flag(&a.value))
}

/// The groups of `re.compile("...")` or of a text, 0 for every other value.
fn compiled(e: &Expr, verbose: bool) -> usize {
    match &e.kind {
        ExprKind::Str(p) => groups(p, verbose),
        ExprKind::Call { callee, args } => match (&callee.kind, args.first().map(|a| &a.value.kind)) {
            (ExprKind::Attr { obj, name, .. }, Some(ExprKind::Str(p))) if is_re(obj) && &*name.name == "compile" => groups(p, is_verbose(args)),
            _ => 0,
        },
        _ => 0,
    }
}

fn collect(b: &Block, known: &mut HashMap<Name, usize>) {
    let mut add = |n: &Name, e: &Expr| {
        let g = compiled(e, false);
        known.entry(n.clone()).and_modify(|k| *k = if *k == g { g } else { 0 }).or_insert(g);
    };
    for s in b {
        match &s.kind {
            StmtKind::Assign { targets, value } => targets.iter().filter_map(last).for_each(|n| add(n, value)),
            StmtKind::Decl { target, value: Some(v), .. } => last(target).into_iter().for_each(|n| add(n, v)),
            StmtKind::Class(c) => {
                c.fields.iter().for_each(|f| f.default.iter().for_each(|d| add(&f.name.name, d)));
                c.consts.iter().for_each(|(n, _, v)| add(&n.name, v));
            }
            _ => {}
        }
    }
    for s in b {
        match &s.kind {
            StmtKind::Class(c) => c.methods.iter().for_each(|m| collect(&m.body, known)),
            StmtKind::Func(f) => collect(&f.body, known),
            _ => crate::scan::child_blocks(s).into_iter().for_each(|b| collect(b, known)),
        }
    }
}

fn findall(e: &mut Expr, known: &HashMap<Name, usize>) {
    let ExprKind::Call { callee, args } = &mut e.kind else { return };
    let ExprKind::Attr { obj, name: method, .. } = &mut callee.kind else { return };
    if &*method.name != "findall" {
        return;
    }
    let Some(pattern) = (if is_re(obj) { args.first().map(|a| &a.value) } else { Some(&**obj) }) else { return };
    let count = last(pattern).and_then(|n| known.get(n)).copied().unwrap_or_else(|| compiled(pattern, is_verbose(args)));
    if count < 2 {
        return;
    }
    method.name = "finditer".into();
    let span = e.span;
    let part = |i: usize| {
        let index = Box::new(Expr { kind: ExprKind::Int(i as _), span });
        Expr { kind: ExprKind::Index { obj: Box::new(name("__match", span)), index }, span }
    };
    let elt = Box::new(Expr { kind: ExprKind::Tuple((1..=count).map(part).collect()), span });
    let iter = Expr { kind: std::mem::replace(&mut e.kind, ExprKind::None), span };
    e.kind = ExprKind::ListComp { elt, clauses: vec![CompClause::For { target: name("__match", span), iter }] };
}

/// Groups that keep their text. The comments of a `verbose` pattern have none.
fn groups(pattern: &str, verbose: bool) -> usize {
    let c: Vec<char> = pattern.chars().collect();
    let (mut n, mut i, mut set) = (0, 0, false);
    while i < c.len() {
        match c[i] {
            '\\' => i += 1,
            // `[]a]` and `[^]a]` begin with a bracket of their own.
            '[' if !set => {
                set = true;
                i += usize::from(c.get(i + 1) == Some(&'^'));
                i += usize::from(c.get(i + 1) == Some(&']'));
            }
            ']' => set = false,
            '#' if verbose && !set => i += c[i..].iter().position(|x| *x == '\n').unwrap_or(c.len()),
            '(' if !set && c[i..].starts_with(&['(', '?', '#']) => i += c[i..].iter().position(|x| *x == ')').unwrap_or(c.len()),
            // `(?(1)yes|no)` has a parenthesis that is no group.
            '(' if !set && c[i..].starts_with(&['(', '?', '(']) => i += 2,
            '(' if !set => {
                let named = c.get(i + 2) == Some(&'P') && c.get(i + 3) == Some(&'<') || c.get(i + 2) == Some(&'<') && !matches!(c.get(i + 3), Some('=' | '!'));
                n += usize::from(c.get(i + 1) != Some(&'?') || named);
            }
            _ => {}
        }
        i += 1;
    }
    n
}
