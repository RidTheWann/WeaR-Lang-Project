//! `@singledispatch` and `update_wrapper` of `functools`.
//!
//! ```text
//! @singledispatch                      def show(x):
//! def show(x): return "?"                  if isinstance(x, int): return show.0(x)
//! @show.register                =>         else: return show.other(x)
//! def _(x: int): return "int"          def show.0(x: int): return "int"
//!                                      def show.other(x): return "?"
//!
//! def g(): ...                         @wraps(f)
//! update_wrapper(g, f)          =>     def g(): ...
//! ```
//!
//! In a class whose objects replace a function, `update_wrapper(self, f)` keeps the name of `f`.

use crate::argparse::{expr, field};
use crate::decorate::{blocks_mut, call, ident, name, param, rewrite, stmt};
use crate::imported::{self, Imported};
use crate::modules::ModId;
use crate::scan::Name;
use std::collections::HashMap;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

const DISPATCH: &str = "singledispatch";
const UPDATE: &str = "update_wrapper";

pub fn run(ast: &mut Module, imports: &HashMap<Span, ModId>, diags: &mut Vec<Diag>) {
    let Some((lib, ..)) = imported::find(ast, imports, "functools", &[DISPATCH, UPDATE]) else { return };
    updates(&mut ast.body, &lib);
    dispatches(&mut ast.body, &lib, diags);
    rewrite(&mut ast.body, &mut |e| {
        if matches!(&e.kind, ExprKind::Call { callee, .. } if lib.real(callee) == Some(UPDATE)) {
            let d = Diag::error(e.span, "`update_wrapper` does not work here", "`update_wrapper` tidak bisa dipakai di sini");
            diags.push(d.help(
                "write it after `def wrapper` in the same block: `update_wrapper(wrapper, f)`, or `update_wrapper(self, f)` in a method",
                "tulis setelah `def wrapper` di blok yang sama: `update_wrapper(wrapper, f)`, atau `update_wrapper(self, f)` di metode",
            ));
            e.kind = ExprKind::None;
        }
    });
}

// ------------------------------------------------------------ update_wrapper

/// The two arguments of a call
fn update(e: &Expr, lib: &Imported) -> Option<(Name, Expr)> {
    let ExprKind::Call { callee, args } = &e.kind else { return None };
    let (Some(UPDATE), [wrapper, of, ..]) = (lib.real(callee), &args[..]) else { return None };
    match &wrapper.value.kind {
        ExprKind::Name(n) if wrapper.name.is_none() && of.name.is_none() => Some((n.clone(), of.value.clone())),
        _ => None,
    }
}

fn updates(b: &mut Block, lib: &Imported) {
    let mut i = 0;
    while i < b.len() {
        let found = match &b[i].kind {
            StmtKind::Expr(e) | StmtKind::Return(Some(e)) => update(e, lib),
            _ => None,
        };
        if let Some((wrapper, of)) = found {
            let span = b[i].span;
            let def = b[..i].iter_mut().rev().find_map(|s| match &mut s.kind {
                StmtKind::Func(f) if f.name.name == wrapper => Some(f),
                _ => None,
            });
            // Every other variable keeps the call, which is an error then.
            if let Some(f) = def {
                Rc::make_mut(f).decorators.push(Decorator { expr: call(name("wraps", span), vec![of], span), span });
                match &mut b[i].kind {
                    StmtKind::Return(e) => *e = Some(name(&wrapper, span)),
                    _ => b[i].kind = StmtKind::Pass,
                }
            } else if &*wrapper == "self" {
                b[i].kind = StmtKind::Assign { targets: vec![field(name("self", span), "__name__", span)], value: field(of, "__name__", span) };
            }
        }
        match &mut b[i].kind {
            StmtKind::Func(f) => updates(&mut Rc::make_mut(f).body, lib),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| updates(&mut Rc::make_mut(m).body, lib)),
            _ => blocks_mut(&mut b[i], &mut |b| updates(b, lib)),
        }
        i += 1;
    }
}

// ------------------------------------------------------------ singledispatch

struct Family {
    func: Rc<FuncDef>,
    span: Span,
    /// Type and function, the last ones first
    parts: Vec<(Expr, Name)>,
}

fn dispatches(b: &mut Block, lib: &Imported, diags: &mut Vec<Diag>) {
    let mut found: Vec<Family> = vec![];
    // `class B(A)`: a function for `B` must be asked before the one for `A`.
    let bases: HashMap<Name, Name> = b
        .iter()
        .filter_map(|s| match &s.kind {
            StmtKind::Class(c) => match &c.base.as_ref()?.kind {
                TypeExprKind::Name { path, .. } => Some((c.name.name.clone(), path.last()?.name.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect();
    for s in b.iter_mut() {
        let span = s.span;
        // `show.register(int, function)`
        if let StmtKind::Expr(Expr { kind: ExprKind::Call { callee, args }, .. }) = &s.kind {
            if let (Some(i), [t, Arg { value: Expr { kind: ExprKind::Name(f), .. }, .. }]) = (family(&found, callee), &args[..]) {
                found[i].parts.insert(0, (t.value.clone(), f.clone()));
                s.kind = StmtKind::Pass;
            }
            continue;
        }
        let StmtKind::Func(f) = &mut s.kind else { continue };
        if f.decorators.iter().any(|d| lib.real(&d.expr) == Some(DISPATCH)) {
            if f.params.first().is_none_or(|p| p.star || p.named) {
                Rc::make_mut(f).decorators.clear();
                diags.push(Diag::error(
                    f.name.span,
                    "`@singledispatch` chooses by the type of the first parameter, but there is none",
                    "`@singledispatch` memilih menurut tipe parameter pertama, tetapi parameter itu tidak ada",
                ));
                continue;
            }
            let general = Rc::make_mut(f);
            general.decorators.retain(|d| lib.real(&d.expr) != Some(DISPATCH));
            let func = Rc::new(general.clone());
            general.name = ident(format!("{}.other", func.name.name), func.name.span);
            found.push(Family { func, span, parts: vec![] });
            continue;
        }
        let mut of = None;
        let mut types = vec![];
        for d in &f.decorators {
            let (callee, args) = match &d.expr.kind {
                ExprKind::Call { callee, args } => (&**callee, &args[..]),
                _ => (&d.expr, &[][..]),
            };
            if let Some(i) = family(&found, callee) {
                of = Some(i);
                types.extend(args.iter().map(|a| a.value.clone()));
            }
        }
        let Some(i) = of else { continue };
        let f = Rc::make_mut(f);
        f.decorators.retain(|d| {
            let callee = if let ExprKind::Call { callee, .. } = &d.expr.kind { callee } else { &d.expr };
            family(&found, callee).is_none()
        });
        if types.is_empty() {
            match f.params.first().and_then(|p| p.ty.as_ref()) {
                Some(t) => classes_of(t, &mut types),
                None => diags.push(
                    Diag::error(f.name.span, "`register` needs the type of the first parameter", "`register` memerlukan tipe parameter pertama")
                        .help("write `def f(x: int):` or `@f.register(int)`", "tulis `def f(x: int):` atau `@f.register(int)`"),
                ),
            }
        }
        let new: Name = format!("{}.{}", found[i].func.name.name, found[i].parts.len()).into();
        // The value has this type anyway; `list` would be a list of unknown elements.
        if let Some(p) = f.params.first_mut() {
            p.ty = None;
        }
        f.name = ident(new.clone(), f.name.span);
        found[i].parts.splice(0..0, types.into_iter().map(|t| (t, new.clone())));
    }
    b.extend(found.into_iter().map(|f| {
        let span = f.span;
        stmt(StmtKind::Func(Rc::new(chooser(f, &bases))), span)
    }));
}

fn family(found: &[Family], callee: &Expr) -> Option<usize> {
    let ExprKind::Attr { obj, name: attr, .. } = &callee.kind else { return None };
    let ExprKind::Name(n) = &obj.kind else { return None };
    found.iter().position(|f| &*attr.name == "register" && f.func.name.name == *n)
}

/// `int`, `int | str`, `list[int]`
fn classes_of(t: &TypeExpr, out: &mut Vec<Expr>) {
    match &t.kind {
        TypeExprKind::Name { path, args } if path.last().is_some_and(|p| &*p.name == "Union") => args.iter().for_each(|t| classes_of(t, out)),
        TypeExprKind::Name { path, .. } => {
            let mut e = name(&path[0].name, t.span);
            for p in &path[1..] {
                e = field(e, &p.name, t.span);
            }
            out.push(e);
        }
        TypeExprKind::Optional(t) => {
            classes_of(t, out);
            out.push(expr(ExprKind::None, t.span));
        }
        _ => {}
    }
}

/// `None` and `type(None)`
fn is_none(t: &Expr) -> bool {
    match &t.kind {
        ExprKind::None => true,
        ExprKind::Call { callee, args } => matches!(&callee.kind, ExprKind::Name(n) if &**n == "type") && matches!(&args[..], [a] if is_none(&a.value)),
        _ => false,
    }
}

/// How many of the classes stand above this one
fn depth(t: &Expr, bases: &HashMap<Name, Name>) -> usize {
    let ExprKind::Name(n) = &t.kind else { return 0 };
    // `bool` is an `int`.
    let mut count = usize::from(&**n == "bool");
    let mut at = n;
    while let Some(b) = bases.get(at).filter(|_| count <= bases.len()) {
        count += 1;
        at = b;
    }
    count
}

/// The function that looks at the type of the first argument
fn chooser(mut f: Family, bases: &HashMap<Name, Name>) -> FuncDef {
    f.parts.sort_by_key(|(t, _)| std::cmp::Reverse(depth(t, bases)));
    let at = f.func.name.span;
    let params: Vec<Param> = f.func.params.iter().enumerate().map(|(i, p)| if i == 0 { param(p.name.name.clone(), None, at) } else { p.clone() }).collect();
    let args = || -> Vec<Arg> {
        let one = |p: &Param| Arg {
            name: p.named.then(|| p.name.clone()),
            value: if p.star { expr(ExprKind::Star(Box::new(name(&p.name.name, at))), at) } else { name(&p.name.name, at) },
        };
        params.iter().map(one).collect()
    };
    let run = |n: &str| vec![stmt(StmtKind::Return(Some(expr(ExprKind::Call { callee: Box::new(name(n, at)), args: args() }, at))), at)];
    let first = params.first().map_or("".into(), |p| p.name.name.clone());
    let mut body = run(&format!("{}.other", f.func.name.name));
    for (t, n) in f.parts.iter().rev() {
        let cond = match &t.kind {
            _ if is_none(t) => expr(ExprKind::Compare(Box::new(name(&first, at)), vec![(CmpOp::Is, expr(ExprKind::None, at))]), at),
            ExprKind::Attr { .. } | ExprKind::Name(_) => call(name("isinstance", at), vec![name(&first, at), t.clone()], at),
            _ => continue,
        };
        body = vec![stmt(StmtKind::If { branches: vec![(cond, run(n))], orelse: Some(body) }, at)];
    }
    FuncDef { params, body, ret: None, ..(*f.func).clone() }
}
