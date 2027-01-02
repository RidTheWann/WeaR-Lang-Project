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
//! Each of these functions uses its own default values. Where they differ, there is one more function for calls without
//! the argument, which the checker finds by its name, see `without`:
//!
//! ```text
//! def show(x, sep=","): ...            def show(x, sep=none): ...
//! @show.register                =>     def show.without.sep(x):
//! def _(x: int, sep=" "): ...              if isinstance(x, int): return show.0(x)
//!                                          else: return show.other(x)
//! ```
//!
//! In a class whose objects replace a function, `update_wrapper(self, f)` keeps the name of `f`.

use crate::argparse::{expr, field};
use crate::check::same_literal;
use crate::decorate::{blocks_mut, call, ident, name, param, rewrite, stmt};
use crate::imported::{self, Imported};
use crate::modules::ModId;
use crate::scan::Name;
use wear_syntax::map::HashMap;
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
    let defs: HashMap<Name, Rc<FuncDef>> = b
        .iter()
        .filter_map(|s| match &s.kind {
            StmtKind::Func(f) => Some((f.name.name.clone(), f.clone())),
            _ => None,
        })
        .collect();
    for mut f in found {
        f.parts.sort_by_key(|(t, _)| std::cmp::Reverse(depth(t, &bases)));
        let open = own_defaults(&f, &defs);
        if open.len() > MOST_OPEN {
            let p = &f.func.params[open[0]].name;
            diags.push(Diag::error(
                p.span,
                format!("too many parameters of `{}` have other default values in the functions of `register`", f.func.name.name),
                format!("terlalu banyak parameter `{}` punya nilai default lain di fungsi-fungsi `register`", f.func.name.name),
            ));
            continue;
        }
        // One function for each choice of arguments that a call leaves out
        b.extend((0..1usize << open.len()).map(|bits| {
            let left_out: Vec<usize> = (0..open.len()).filter(|i| bits >> i & 1 == 1).map(|i| open[i]).collect();
            stmt(StmtKind::Func(Rc::new(chooser(&f, &defs, &open, &left_out))), f.span)
        }));
    }
}

/// Parameters with other default values than the one in the function for all types, or with a value that is made once.
const MOST_OPEN: usize = 4;

/// The name of the function for calls of `func` without the arguments `names`
pub fn without<'n>(func: &str, names: impl Iterator<Item = &'n Name>) -> String {
    names.fold(format!("{func}.without"), |all, n| format!("{all}.{n}"))
}

/// The places of the parameters whose default value is that of the function that is chosen
fn own_defaults(f: &Family, defs: &HashMap<Name, Rc<FuncDef>>) -> Vec<usize> {
    let plain = |d: &Expr| matches!(d.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None);
    let same = |i: usize, d: &Expr| {
        let others = f.parts.iter().filter_map(|(_, n)| defs.get(n)?.params.get(i));
        plain(d) && others.into_iter().all(|p| p.default.as_ref().is_some_and(|e| same_literal(d, e)))
    };
    let params = f.func.params.iter().enumerate();
    params.filter(|(i, p)| !p.star && !p.rest && p.default.as_ref().is_some_and(|d| !same(*i, d))).map(|p| p.0).collect()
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

/// The function that looks at the type of the first argument. `open`: see `own_defaults`; the call has no arguments for
/// the parameters `left_out`.
fn chooser(f: &Family, defs: &HashMap<Name, Rc<FuncDef>>, open: &[usize], left_out: &[usize]) -> FuncDef {
    let at = f.func.name.span;
    let args = |n: &str| -> Vec<Arg> {
        // `show.0(x, end=end)` without `sep`, which stands in front of `end`
        let shown = |i: usize, p: &Param| defs.get(n).and_then(|d| d.params.get(i)).map_or(p.name.clone(), |p| p.name.clone());
        let one = |(i, p): (usize, &Param)| Arg {
            name: if p.named { Some(p.name.clone()) } else { left_out.iter().any(|l| *l < i).then(|| shown(i, p)) },
            value: if p.star { expr(ExprKind::Star(Box::new(name(&p.name.name, at))), at) } else { name(&p.name.name, at) },
        };
        f.func.params.iter().enumerate().filter(|(i, _)| !left_out.contains(i)).map(one).collect()
    };
    let run = |n: &str| vec![stmt(StmtKind::Return(Some(expr(ExprKind::Call { callee: Box::new(name(n, at)), args: args(n) }, at))), at)];
    let first = f.func.params.first().map_or("".into(), |p| p.name.name.clone());
    let params = f.func.params.iter().enumerate().filter(|(i, _)| !left_out.contains(i)).map(|(i, p)| match i {
        0 => param(p.name.name.clone(), None, at),
        // No call uses this value.
        _ if open.contains(&i) => Param { default: Some(expr(ExprKind::None, at)), ..p.clone() },
        _ => p.clone(),
    });
    let params = params.collect();
    let mut body = run(&format!("{}.other", f.func.name.name));
    for (t, n) in f.parts.iter().rev() {
        let cond = match &t.kind {
            _ if is_none(t) => expr(ExprKind::Compare(Box::new(name(&first, at)), vec![(CmpOp::Is, expr(ExprKind::None, at))]), at),
            ExprKind::Attr { .. } | ExprKind::Name(_) => call(name("isinstance", at), vec![name(&first, at), t.clone()], at),
            _ => continue,
        };
        body = vec![stmt(StmtKind::If { branches: vec![(cond, run(n))], orelse: Some(body) }, at)];
    }
    let own = match left_out {
        [] => f.func.name.clone(),
        _ => ident(without(&f.func.name.name, left_out.iter().map(|i| &f.func.params[*i].name.name)), at),
    };
    FuncDef { name: own, params, body: body.into(), ret: None, ..(*f.func).clone() }
}
