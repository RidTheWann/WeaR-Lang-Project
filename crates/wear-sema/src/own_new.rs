//! `__new__`, mostly for an object that everybody shares:
//!
//! ```text
//! class Config:
//!     _one = None
//!     def __new__(cls, *args, **kwargs):
//!         if cls._one is None: cls._one = super().__new__(cls)
//!         return cls._one
//!     def __init__(self, path): self.path = path
//! ```
//!
//! `Config("a")` calls `Config.made@Config("a")` then, which does what Python does: `x = cls.new@Config("a")`,
//! `x.init@Config("a")`, `return x`. A new object is `cls(__bare=True)`. `__init__` is a method like any other, and the
//! fields get their values when it runs, see `late_fields.rs`. The methods have the names of their classes because those
//! of a subclass take other arguments.

use crate::decorate::{attr, ident, name, rewrite, stmt};
use crate::modules::Loaded;
use crate::scan::{self, Name};
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

pub fn made_name(class: &str) -> String {
    ["made@", class].concat()
}
/// The argument of a call that gives a new object without running any of the methods.
pub const BARE: &str = "__bare";
const NEW: &str = "new@";
const INIT: &str = "init@";
const PLAIN: &str = "plain@";

struct Known {
    bases: Vec<Name>,
    class: Rc<ClassDef>,
}

fn method<'a>(c: &'a ClassDef, n: &str) -> Option<&'a Rc<FuncDef>> {
    c.methods.iter().find(|m| &*m.name.name == n)
}

/// A metaclass whose `__call__` makes the objects:
///
/// ```text
/// class Singleton(type):
///     _all = {}
///     def __call__(cls, *args, **kwargs):
///         if cls not in cls._all: cls._all[cls] = super().__call__(*args, **kwargs)
///         return cls._all[cls]
/// class Config(metaclass=Singleton): ...
/// ```
///
/// `Config` and the classes below it get a copy of this method, `new@Config`, where `cls._all` is `Singleton._all` and
/// `super().__call__(...)` is `cls(..., __bare=True)` or `cls.plain@Config(...)`.
pub fn metaclasses(l: &mut Loaded, diags: &mut Vec<Diag>) {
    let is_type = |t: &TypeExpr| matches!(&t.kind, TypeExprKind::Name { path, args } if args.is_empty() && path.len() == 1 && &*path[0].name == "type");
    let user = || l.mods.iter().filter(|m| !m.is_std).flat_map(|m| &m.ast.body);
    let mut metas: HashMap<Name, Rc<ClassDef>> = HashMap::default();
    let mut classes: HashMap<Name, Rc<ClassDef>> = HashMap::default();
    for s in user() {
        let StmtKind::Class(c) = &s.kind else { continue };
        match c.base.as_ref().is_some_and(is_type) {
            true => metas.insert(c.name.name.clone(), c.clone()),
            false => classes.insert(c.name.name.clone(), c.clone()),
        };
    }
    let of = |c: &ClassDef| -> Option<Name> {
        let mut at = Some(c);
        let mut steps = 0..classes.len();
        while let (Some(c), Some(_)) = (at, steps.next()) {
            if let Some(o) = c.options.iter().find(|o| is_meta(o)) {
                return if let ExprKind::Name(n) = &o.value.kind { Some(n.clone()) } else { Some("".into()) };
            }
            at = above(c, &classes);
        }
        None
    };
    let init = |c: &ClassDef| -> Option<Rc<FuncDef>> {
        let mut at = Some(c);
        let mut steps = 0..classes.len();
        while let (Some(c), Some(_)) = (at, steps.next()) {
            if let Some(f) = method(c, "__init__") {
                return Some(f.clone());
            }
            at = above(c, &classes);
        }
        None
    };
    let mut makers: HashMap<Name, [Rc<FuncDef>; 3]> = HashMap::default();
    for c in classes.values() {
        let Some(m) = of(c).and_then(|n| metas.get(&n)) else { continue };
        if let Some(f) = method(m, "__call__").filter(|f| f.params.first().is_some_and(|p| !p.star)) {
            let (n, at) = (c.name.name.clone(), c.name.span);
            let run = called(m, f, c, init(c).as_deref());
            // `made` leaves out `cls`, which `run` has no more.
            let all = FuncDef { params: std::iter::once(crate::decorate::param("cls", None, at)).chain(run.params.iter().cloned()).collect(), ..(*run).clone() };
            let plain = plain(&n, init(c).as_deref(), at);
            makers.insert(n.clone(), [run, plain, made(&n, true, Some((n.clone(), Rc::new(all))), None, at)]);
        }
    }
    for s in l.mods.iter_mut().filter(|m| !m.is_std).flat_map(|m| &mut m.ast.body) {
        let StmtKind::Class(c) = &mut s.kind else { continue };
        let n = c.name.name.clone();
        let unknown = c.options.iter().find(|o| is_meta(o)).filter(|o| !matches!(&o.value.kind, ExprKind::Name(n) if metas.contains_key(n)));
        let wrong = match (metas.contains_key(&n), unknown) {
            (_, Some(o)) => Some(o.value.span),
            (true, None) => c.methods.iter().find(|m| &*m.name.name != "__call__").map(|m| m.name.span),
            _ => None,
        };
        if let Some(at) = wrong {
            diags.push(
                Diag::error(at, "a metaclass can only have `__call__` and values", "metaclass hanya bisa punya `__call__` dan nilai")
                    .help("to do something for every subclass, write `def __init_subclass__(cls):` in the base class", "untuk melakukan sesuatu bagi setiap kelas turunan, tulis `def __init_subclass__(cls):` di kelas induknya"),
            );
        }
        if c.options.iter().any(is_meta) || metas.contains_key(&n) || makers.contains_key(&n) {
            let c = Rc::make_mut(c);
            c.options.retain(|o| !is_meta(o));
            if metas.contains_key(&n) {
                c.base = None;
                c.methods.clear();
            }
            c.methods.extend(makers.remove(&n).into_iter().flatten());
        }
    }
}

/// The first base class. `class Parser(argparse.Parser)` is no class above itself.
fn above<'a>(c: &ClassDef, classes: &'a HashMap<Name, Rc<ClassDef>>) -> Option<&'a ClassDef> {
    let TypeExprKind::Name { path, .. } = &c.base.as_ref()?.kind else { return None };
    let name = &path.last()?.name;
    classes.get(name).map(|c| &**c).filter(|_| *name != c.name.name)
}

fn is_meta(o: &Arg) -> bool {
    o.name.as_ref().is_some_and(|n| &*n.name == "metaclass")
}

/// `new@Config` from `def __call__(cls, *args, **kwargs)` of its metaclass
fn called(meta: &ClassDef, f: &FuncDef, c: &ClassDef, init: Option<&FuncDef>) -> Rc<FuncDef> {
    let mut f = f.clone();
    let cls = f.params.remove(0).name;
    let passed = |a: &Arg, p: &Param| {
        let value = if let ExprKind::Star(x) = &a.value.kind { x } else { &a.value };
        (p.star || p.rest) && matches!(&value.kind, ExprKind::Name(n) if *n == p.name.name)
    };
    let makes = |e: &Expr| matches!(&e.kind, ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Attr { name, .. } if &*name.name == "__call__"));
    // `*args` and `**kwargs` that only go on to the new object are the arguments of its class.
    let (mut reads, mut given) = (0, 0);
    each(&f.body, &mut |e| match &e.kind {
        ExprKind::Name(n) if f.params.iter().any(|p| p.name.name == *n) => reads += 1,
        ExprKind::Call { args, .. } if makes(e) => given += args.iter().filter(|a| f.params.iter().any(|p| passed(a, p))).count(),
        _ => {}
    });
    let simple = f.params.iter().all(|p| p.star || p.rest) && reads == given;
    let own: Vec<Param> = init.map_or(vec![], |f| f.params[1..].to_vec());
    let old = std::mem::take(&mut f.params);
    f.params = if simple { own.clone() } else { old.clone() };
    rewrite(&mut f.body, &mut |e| {
        let (makes, span) = (makes(e), e.span);
        match &mut e.kind {
            ExprKind::Call { callee, args } if makes => {
                let of_type = matches!(&callee.kind, ExprKind::Attr { obj, .. } if matches!(&obj.kind, ExprKind::Name(n) if &**n == "type"));
                if of_type && !args.is_empty() {
                    args.remove(0);
                }
                if simple {
                    **callee = name(&cls.name, span);
                    *args = bare_args(&own, span);
                } else {
                    **callee = attr(&cls.name, &ident(format!("{PLAIN}{}", c.name.name), span), span);
                }
            }
            ExprKind::Attr { obj, name: n, .. } if matches!(&obj.kind, ExprKind::Name(x) if *x == cls.name) && meta.fields.iter().any(|f| f.name.name == n.name) => {
                **obj = name(&meta.name.name, obj.span);
            }
            _ => {}
        }
    });
    f.name = ident(format!("{NEW}{}", c.name.name), c.name.span);
    f.cls = Some(cls);
    Rc::new(f)
}

fn bare_args(params: &[Param], span: Span) -> Vec<Arg> {
    let mut args = handed(params, span);
    args.push(Arg { name: Some(ident(BARE, span)), value: Expr { kind: ExprKind::Bool(true), span } });
    args
}

/// `def plain@Config(cls, path): return cls(path, __bare=True)` for a `__call__` that does more with its arguments: the
/// function can be called with a list and a dict.
fn plain(class: &Name, init: Option<&FuncDef>, span: Span) -> Rc<FuncDef> {
    let params: Vec<Param> = init.map_or(vec![], |f| f.params[1..].to_vec());
    let value = Expr { kind: ExprKind::Call { callee: Box::new(name("cls", span)), args: bare_args(&params, span) }, span };
    let f = crate::decorate::method(&format!("{PLAIN}{class}"), params, Some(class), vec![stmt(StmtKind::Return(Some(value)), span)], span);
    Rc::new(FuncDef { cls: Some(ident("cls", span)), ..(*f).clone() })
}

/// The parameters as the arguments of another call
fn handed(params: &[Param], span: Span) -> Vec<Arg> {
    let value = |p: &Param| Arg {
        name: (p.named && !p.star && !p.rest).then(|| p.name.clone()),
        value: match p.star {
            true => Expr { kind: ExprKind::Star(Box::new(name(&p.name.name, span))), span },
            false => name(&p.name.name, span),
        },
    };
    let rest = params.iter().filter(|p| p.rest).map(|p| Arg { name: Some(ident("**", span)), value: name(&p.name.name, span) });
    params.iter().filter(|p| !p.rest).map(value).chain(rest).collect()
}

pub fn run(l: &mut Loaded) {
    let mut all: HashMap<Name, Known> = HashMap::default();
    let mut twice: HashSet<Name> = HashSet::default();
    for s in l.mods.iter().filter(|m| !m.is_std).flat_map(|m| &m.ast.body) {
        let StmtKind::Class(c) = &s.kind else { continue };
        let last = |t: &TypeExpr| match &t.kind {
            TypeExprKind::Name { path, .. } => path.last().filter(|p| p.name != c.name.name).map_or("".into(), |p| p.name.clone()),
            _ => "".into(),
        };
        let known = Known { bases: c.bases().map(last).collect(), class: c.clone() };
        if all.insert(c.name.name.clone(), known).is_some() {
            twice.insert(c.name.name.clone());
        }
    }
    let mut found: Vec<&Name> = all.iter().filter(|(_, k)| method(&k.class, "__new__").is_some()).map(|x| x.0).collect();
    found.sort();
    let mut classes: HashSet<Name> = HashSet::default();
    for first in found {
        // All classes above and below: `super().__init__()` goes from one to the other.
        let mut family = vec![first.clone()];
        let mut i = 0;
        while let Some(n) = family.get(i).cloned() {
            let above = all.get(&n).map_or(vec![], |k| k.bases.clone());
            let below = all.iter().filter(|(_, k)| k.bases.contains(&n)).map(|x| x.0.clone());
            for x in above.into_iter().chain(below) {
                if !family.contains(&x) {
                    family.push(x);
                }
            }
            i += 1;
        }
        let fits = |n: &Name| {
            let Some(k) = all.get(n) else { return false };
            let plain = !twice.contains(n) && !k.class.is_struct && k.class.decorators.is_empty() && k.class.generics.is_empty() && k.bases.len() < 2;
            plain && method(&k.class, "__new__").is_none_or(|f| makes(f))
        };
        if family.iter().all(fits) {
            classes.extend(family);
        }
    }
    if classes.is_empty() {
        return;
    }
    // The nearest method of this name, and its class.
    let nearest = |n: &Name, m: &str| -> Option<(Name, Rc<FuncDef>)> {
        let mut at = Some(n.clone());
        // More steps than classes: `class A(B)` and `class B(A)`.
        let mut steps = 0..all.len();
        while let (Some(k), Some(_)) = (at.and_then(|n| all.get(&n)), steps.next()) {
            if let Some(f) = method(&k.class, m) {
                return Some((k.class.name.name.clone(), f.clone()));
            }
            at = k.bases.first().cloned();
        }
        None
    };
    for s in l.mods.iter_mut().filter(|m| !m.is_std).flat_map(|m| &mut m.ast.body) {
        let StmtKind::Class(c) = &mut s.kind else { continue };
        let n = c.name.name.clone();
        if !classes.contains(&n) {
            continue;
        }
        let above = all[&n].bases.first().cloned();
        let class_above = |m: &str| above.as_ref().and_then(|b| nearest(b, m)).map(|x| x.0);
        let (new_above, init_above) = (class_above("__new__"), class_above("__init__"));
        let (new, init) = (nearest(&n, "__new__"), nearest(&n, "__init__"));
        let family = above.is_some() || all.values().any(|k| k.bases.contains(&n));
        let c = Rc::make_mut(c);
        for m in &mut c.methods {
            let m = Rc::make_mut(m);
            let class_of = |n: &str| if all.contains_key(n) { nearest(&n.into(), "__init__").map(|x| x.0) } else { None };
            rewrite(&mut m.body, &mut |e| super_calls(e, &new_above, &init_above, &n, &class_of));
            match &*m.name.name {
                "__new__" => {
                    m.name.name = format!("{NEW}{n}").into();
                    m.decorators.clear();
                    let cls = m.params.remove(0);
                    m.cls = Some(cls.name);
                }
                "__init__" => m.name.name = format!("{INIT}{n}").into(),
                _ => {}
            }
        }
        c.methods.push(made(&n, family, new, init, c.name.span));
    }
}

/// `def __new__(cls, ...)` that asks the class above for the object: `super().__new__(cls)` or `object.__new__(cls)`.
fn makes(f: &FuncDef) -> bool {
    let Some(cls) = f.params.first().filter(|p| !p.star && !p.rest) else { return false };
    let mut ok = true;
    each(&f.body, &mut |e| {
        if let Some(args) = new_call(e) {
            ok &= matches!(&args.first().map(|a| &a.value.kind), Some(ExprKind::Name(n)) if *n == cls.name.name);
        }
    });
    ok
}

fn each(b: &Block, f: &mut dyn FnMut(&Expr)) {
    fn of(e: &Expr, f: &mut dyn FnMut(&Expr)) {
        f(e);
        scan::each_child(e, &mut |x| of(x, f));
    }
    for s in b {
        scan::stmt_exprs(s).for_each(|e| of(e, f));
        scan::child_blocks(s).for_each(|b| each(b, f));
    }
}

fn new_call(e: &Expr) -> Option<&Vec<Arg>> {
    let ExprKind::Call { callee, args } = &e.kind else { return None };
    let ExprKind::Attr { name, .. } = &callee.kind else { return None };
    (&*name.name == "__new__").then_some(args)
}

fn super_calls(e: &mut Expr, new_above: &Option<Name>, init_above: &Option<Name>, class: &Name, init_of: &dyn Fn(&str) -> Option<Name>) {
    let span = e.span;
    if new_call(e).is_some() {
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        let cls = args.remove(0).value;
        if let Some(above) = new_above {
            **callee = Expr { kind: ExprKind::Attr { obj: Box::new(cls), name: ident(format!("{NEW}{above}"), span), optional: false }, span };
        } else {
            **callee = cls;
            *args = vec![Arg { name: Some(ident(BARE, span)), value: Expr { kind: ExprKind::Bool(true), span } }];
        }
        return;
    }
    let ExprKind::Call { callee, args } = &mut e.kind else { return };
    let ExprKind::Attr { obj, name: called, .. } = &mut callee.kind else { return };
    if &*called.name != "__init__" {
        return;
    }
    let of = match &obj.kind {
        ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "super") => {
            **obj = name("self", span);
            init_above.clone()
        }
        ExprKind::Name(n) if init_of(n).is_some() && !args.is_empty() => {
            let of = init_of(n);
            **obj = args.remove(0).value;
            of
        }
        // `self.__init__()` begins again.
        _ => init_of(class),
    };
    match of {
        Some(of) => called.name = format!("{INIT}{of}").into(),
        None => e.kind = ExprKind::None,
    }
}

/// `def made@Config(cls, path): x = cls.new@Config(path); x.init@Config(path); return x`
fn made(class: &Name, shared: bool, new: Option<(Name, Rc<FuncDef>)>, init: Option<(Name, Rc<FuncDef>)>, span: Span) -> Rc<FuncDef> {
    let params: Vec<Param> = init.as_ref().or(new.as_ref()).map_or(vec![], |f| f.1.params[1..].to_vec());
    let given = |f: &FuncDef| -> Vec<Arg> {
        let own = &f.params[1..];
        let reads: HashSet<Name> = {
            let mut out = HashSet::default();
            each(&f.body, &mut |e| {
                if let (ExprKind::Name(n), None) = (&e.kind, new_call(e)) {
                    out.insert(n.clone());
                }
            });
            out
        };
        // `def __new__(cls, *args, **kwargs)` mostly does nothing with them.
        let ignored = params.len() != own.len() && own.iter().all(|p| (p.star || p.rest) && !reads.contains(&p.name.name));
        if ignored {
            return vec![];
        }
        handed(&params, span)
    };
    let x = ident("__x", span);
    let call = |obj: &str, m: &str, args: Vec<Arg>| Expr { kind: ExprKind::Call { callee: Box::new(attr(obj, &ident(m, span), span)), args }, span };
    let new = match &new {
        Some((c, f)) => call("cls", &format!("{NEW}{c}"), given(f)),
        None => {
            let args = vec![Arg { name: Some(ident(BARE, span)), value: Expr { kind: ExprKind::Bool(true), span } }];
            Expr { kind: ExprKind::Call { callee: Box::new(name("cls", span)), args }, span }
        }
    };
    let mut body = vec![stmt(StmtKind::Assign { targets: vec![name(&x.name, span)], value: new }, span)];
    let mut rest = vec![];
    if let Some((c, f)) = &init {
        rest.push(stmt(StmtKind::Expr(call(&x.name, &format!("{INIT}{c}"), given(f))), span));
    }
    rest.push(stmt(StmtKind::Return(Some(name(&x.name, span))), span));
    if shared {
        // `_all[cls]` with the objects of all subclasses
        let asked = Span { hi: span.hi + 1, ..span };
        let test = crate::decorate::call(name("isinstance", asked), vec![name(&x.name, asked), name("cls", asked)], asked);
        body.push(stmt(StmtKind::If { branches: vec![(test, rest)], orelse: None }, span));
        let text = Expr { kind: ExprKind::Str(format!("{class}() gives an object of another class").into()), span };
        body.push(stmt(StmtKind::Raise(Some(crate::decorate::call(name("TypeError", span), vec![text], span)), None), span));
    } else {
        body.extend(rest);
    }
    let f = crate::decorate::method(&made_name(class), params.clone(), Some(class), body, span);
    Rc::new(FuncDef { cls: Some(ident("cls", span)), ..(*f).clone() })
}
