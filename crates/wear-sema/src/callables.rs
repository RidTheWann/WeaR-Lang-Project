//! `return inc` where `inc` has default values: a function value has a fixed number of arguments, so the default values
//! count only in calls by name. If the program calls a function value with other numbers of arguments or with names,
//! it is checked once more with objects in the place of such functions:
//!
//! ```text
//! def counter():                       class inc:
//!     n = 0                                def __init__(self, f, name): self.f, self.__name__ = f, name
//!     def inc(by=1):            =>         def __call__(self, by=1): return self.f(by)
//!         nonlocal n
//!         n += by                      def counter():
//!     return inc                           ...
//! k = counter()                            inc.one = inc(lambda by: inc(by), "inc")
//! k(); k(by=5)                             return inc.one
//! ```
//!
//! Every use of the function behind its definition is the same object, so `ops["inc"] is inc` is true.

use crate::decorate::{attr, blocks_mut, call, exprs_mut, ident, method, name, named_type, param, parts_mut, stmt};
use crate::rebind::MARK;
use crate::scan::{self, Name};
use std::rc::Rc;
use wear_syntax::ast::*;

/// False: there is no such function.
pub fn run(body: &mut Block, count: &mut usize) -> bool {
    let mut classes = vec![];
    scope(body, &[], true, count, &mut classes);
    let any = !classes.is_empty();
    body.extend(classes);
    any
}

/// `outer`: type parameters of the functions around it.
fn scope(body: &mut Block, outer: &[Name], module: bool, count: &mut usize, classes: &mut Vec<Stmt>) {
    let mut found = vec![];
    functions(body, &mut found);
    for f in &found {
        let n = &f.name.name;
        if !fits(f) || found.iter().filter(|g| g.name.name == *n).count() > 1 || rebound(body, n) {
            continue;
        }
        *count += 1;
        let class: Name = format!("{}{MARK}0{count}", n.split(MARK).next().unwrap_or(n)).into();
        let used = uses(body, f, &class, module);
        if used {
            classes.push(object(f, &class, outer));
        }
    }
    inner(body, &mut |f| {
        let all: Vec<Name> = outer.iter().cloned().chain(f.generics.iter().map(|g| g.name.clone())).collect();
        scope(&mut f.body, &all, false, count, classes)
    });
}

/// The functions of a scope.
fn functions(b: &Block, out: &mut Vec<Rc<FuncDef>>) {
    for s in b {
        if let StmtKind::Func(f) = &s.kind {
            out.push(f.clone());
        }
        scan::child_blocks(s).into_iter().for_each(|b| functions(b, out));
    }
}

/// Calls `f` for the functions of a scope, those of its classes included.
fn inner(b: &mut Block, f: &mut dyn FnMut(&mut FuncDef)) {
    for s in b {
        match &mut s.kind {
            StmtKind::Func(g) => f(Rc::make_mut(g)),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| f(Rc::make_mut(m))),
            _ => blocks_mut(s, &mut |b| inner(b, f)),
        }
    }
}

fn fits(f: &FuncDef) -> bool {
    let plain = f.params.iter().all(|p| p.default.as_ref().is_none_or(constant));
    plain && f.params.iter().any(|p| p.default.is_some() || p.star || p.rest) && f.decorators.iter().all(|d| d.path() == "called") && f.generics.is_empty()
}

/// The type has one of these names in it.
fn names(t: &TypeExpr, of: &[Name]) -> bool {
    match &t.kind {
        TypeExprKind::Name { path, args } => of.contains(&path[0].name) || args.iter().any(|t| names(t, of)),
        TypeExprKind::Optional(t) => names(t, of),
        _ => !of.is_empty(),
    }
}

fn constant(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None => true,
        ExprKind::Unary(_, x) => constant(x),
        ExprKind::Tuple(xs) => xs.iter().all(constant),
        // One that is kept in a variable of the module
        ExprKind::Name(n) => crate::lasting::default_of(n).is_some(),
        _ => false,
    }
}

/// The name stands for something else somewhere.
fn rebound(b: &Block, n: &Name) -> bool {
    let is = |ps: &[Param]| ps.iter().any(|p| p.name.name == *n);
    fn lambda(e: &Expr, is: &dyn Fn(&[Param]) -> bool) -> bool {
        let mut found = matches!(&e.kind, ExprKind::Lambda { params, .. } if is(params));
        scan::each_child(e, &mut |x| found |= lambda(x, is));
        found
    }
    let assigned = scan::writes(b);
    assigned.names.contains_key(n) || {
        fn below(b: &Block, n: &Name, is: &dyn Fn(&[Param]) -> bool) -> bool {
            b.iter().any(|s| {
                let own = match &s.kind {
                    StmtKind::Func(f) => is(&f.params) || below(&f.body, n, is),
                    StmtKind::Class(c) => c.name.name == *n || c.methods.iter().any(|m| is(&m.params) || below(&m.body, n, is)),
                    _ => false,
                };
                own || scan::stmt_exprs(s).into_iter().any(|e| lambda(e, is)) || scan::child_blocks(s).into_iter().any(|b| below(b, n, is))
            })
        }
        below(b, n, &is)
    }
}

/// Calls `f` for the expressions of a scope and of everything inside it.
fn block(b: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
    for s in b.iter_mut() {
        exprs_mut(s, f);
        blocks_mut(s, &mut |b| block(b, f));
    }
    inner_all(b, f);
}

fn inner_all(b: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
    b.iter_mut().for_each(|s| functions_in(s, f));
}

/// The bodies of a function or of the methods of a class
fn functions_in(s: &mut Stmt, f: &mut dyn FnMut(&mut Expr)) {
    match &mut s.kind {
        StmtKind::Func(g) => block(&mut Rc::make_mut(g).body, f),
        StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| block(&mut Rc::make_mut(m).body, f)),
        _ => {}
    }
}

/// Puts objects of `class` in the place of the function `f` in its scope: behind the definition always the same one.
fn uses(body: &mut Block, f: &Rc<FuncDef>, class: &Name, module: bool) -> bool {
    let at = f.name.span;
    let one: Name = format!("{class}.one").into();
    let object = |e: &Expr, shared: bool| if shared { name(&one, e.span) } else { wrapped(e, f, class) };
    let place = body.iter().position(|s| matches!(&s.kind, StmtKind::Func(g) if g.name.span == at));
    let (mut used, mut kept) = (false, false);
    for (i, s) in body.iter_mut().enumerate() {
        let behind = place.is_some_and(|p| i > p);
        // The functions of a module run when all of them are there.
        let inside = behind || module && place.is_some();
        let mut found = [false; 2];
        exprs_mut(s, &mut |e| value(e, f, &|e| object(e, behind), &mut found[0]));
        blocks_mut(s, &mut |b| block(b, &mut |e| value(e, f, &|e| object(e, behind), &mut found[0])));
        functions_in(s, &mut |e| value(e, f, &|e| object(e, inside), &mut found[1]));
        used |= found[0] || found[1];
        kept |= found[0] && behind || found[1] && inside;
    }
    if let (true, Some(p)) = (kept, place) {
        let (target, fresh) = (name(&one, at), wrapped(&name(&f.name.name, at), f, class));
        let kind = match module {
            true => StmtKind::Decl { kind: DeclKind::Const, target, ty: None, value: Some(fresh) },
            false => StmtKind::Assign { targets: vec![target], value: fresh },
        };
        body.insert(p + 1, stmt(kind, at));
    }
    used
}

/// Every use of the function but `inc(...)` and `inc.__name__`.
fn value(e: &mut Expr, f: &FuncDef, new: &dyn Fn(&Expr) -> Expr, used: &mut bool) {
    let is = |e: &Expr| matches!(&e.kind, ExprKind::Name(n) if *n == f.name.name);
    if is(e) {
        *e = new(e);
        *used = true;
        return;
    }
    match &mut e.kind {
        ExprKind::Call { callee, args } if is(callee) => args.iter_mut().for_each(|a| value(&mut a.value, f, new, used)),
        ExprKind::Attr { obj, .. } if is(obj) => {}
        ExprKind::Lambda { body: LambdaBody::Block(b), .. } => block(Rc::make_mut(b), &mut |e| value(e, f, new, used)),
        _ => parts_mut(e, &mut |x| value(x, f, new, used)),
    }
}

/// `inc(by)`, `hi(name, *rest, end=end, **options)`
pub fn passed(callee: Expr, f: &FuncDef) -> Expr {
    let at = callee.span;
    let arg = |p: &Param| {
        let x = name(&p.name.name, at);
        match () {
            _ if p.star => Arg { name: None, value: Expr { kind: ExprKind::Star(Box::new(x)), span: at } },
            _ if p.rest => Arg { name: Some(ident("**", at)), value: x },
            _ => Arg { name: p.named.then(|| p.name.clone()), value: x },
        }
    };
    Expr { kind: ExprKind::Call { callee: Box::new(callee), args: f.params.iter().map(arg).collect() }, span: at }
}

fn wrapped(e: &Expr, f: &FuncDef, class: &Name) -> Expr {
    let at = e.span;
    let params = f.params.iter().map(|p| param(p.name.name.clone(), None, at)).collect();
    let body = LambdaBody::Expr(Box::new(passed(e.clone(), f)));
    // `@wraps(g)`: the name is the one of `g`.
    let shown = match crate::decls::wrapped_name(f) {
        Some(g) => attr(g, &ident("__name__", at), at),
        None => Expr { kind: ExprKind::Str(crate::decls::short_name(f).into()), span: at },
    };
    call(name(class, at), vec![Expr { kind: ExprKind::Lambda { params, body }, span: at }, shown], at)
}

fn object(f: &FuncDef, class: &Name, outer: &[Name]) -> Stmt {
    let at = f.name.span;
    let field = ident("f", at);
    let own = || param("self", None, at);
    let set = |field: &Ident, of: &str| stmt(StmtKind::Assign { targets: vec![attr("self", field, at)], value: name(of, at) }, at);
    let start = vec![set(&field, "f"), set(&ident("__name__", at), "name")];
    let mut run = passed(attr("self", &field, at), f);
    if let ExprKind::Call { args, .. } = &mut run.kind {
        for a in args {
            a.name = None;
            if let ExprKind::Star(x) = &a.value.kind {
                a.value = (**x).clone();
            }
        }
    }
    let known = |p: &Param| Param { ty: p.ty.clone().filter(|t| !names(t, outer)), ..p.clone() };
    let params = [own()].into_iter().chain(f.params.iter().map(known)).collect();
    let c = ClassDef {
        name: ident(class.clone(), at),
        generics: vec![],
        is_struct: false,
        base: None,
        more: vec![],
        unsaid: vec![],
        options: vec![],
        protocol: false,
        fields: vec![],
        consts: vec![],
        methods: vec![
            method("__init__", vec![own(), param("f", None, at), param("name", Some(named_type("str", at)), at)], None, start, at),
            method("__call__", params, None, vec![stmt(StmtKind::Return(Some(run)), at)], at),
        ],
        decorators: vec![],
        doc: None,
        span: at,
    };
    stmt(StmtKind::Class(Rc::new(c)), at)
}
