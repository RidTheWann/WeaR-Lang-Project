//! Names that are written like arguments or fields, but belong to a dict or a function.
//!
//! `counter.count = 0` below `def counter()`: a function keeps a value.
//!
//! It becomes a variable next to the function. Python shows it through every name of the function,
//! here only the name in its `def` counts, and that of a function with a decorator:
//!
//! ```text
//! def counted(f):                          the copy of `counted` for `add`:
//!     def wrapper(*args):                      global __add_calls
//!         wrapper.calls += 1                   __add_calls = 0
//!         return f(*args)            =>        def wrapper(a, b):
//!     wrapper.calls = 0                            global __add_calls
//!     return wrapper                               __add_calls += 1 ...
//! @counted
//! def add(a, b): ...
//! print(add.calls)                         print(__add_calls)
//! ```

use crate::decorate::{ident, rewrite};
use crate::scan::{self, Name};
use wear_syntax::map::HashMap;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::marks::{Mark, Marks};

/// The variable for each function and attribute.
pub type Attrs = HashMap<(Name, Name), Name>;

pub fn module(body: &mut Block) {
    block(body, true);
    if !Marks::of(body).has(Mark::NAMED_ITEMS) {
        return;
    }
    let update = body.iter().any(|s| match &s.kind {
        StmtKind::Class(c) => c.methods.iter().any(|m| &*m.name.name == "update"),
        _ => false,
    });
    let dicts: Vec<&str> = ["dict", "kamus"].into_iter().filter(|n| !defines(body, n)).collect();
    let mut f = |e: &mut Expr| named(e, &dicts, !update);
    rewrite(body, &mut f);
    methods(body, &mut |m| rewrite(&mut m.body, &mut f));
}

/// The file has a function, class, variable or import with this name.
pub fn defines(b: &Block, name: &str) -> bool {
    let is = |n: &Ident| &*n.name == name;
    scan::plain_locals(b, &[], true).contains_key(name)
        || b.iter().any(|s| match &s.kind {
            StmtKind::Func(f) => is(&f.name),
            StmtKind::Class(c) => is(&c.name),
            StmtKind::Import(Import::From { names, .. }) => names.iter().any(|(n, alias)| is(alias.as_ref().unwrap_or(n))),
            _ => false,
        })
}

/// `dict(a=1)` is `{"a": 1}`, and `d.update(a=1)` is `d.update({"a": 1})`. `dicts` are the names of `dict`.
fn named(e: &mut Expr, dicts: &[&str], update: bool) {
    let span = e.span;
    let ExprKind::Call { callee, args } = &mut e.kind else { return };
    let call = match &callee.kind {
        ExprKind::Name(n) if dicts.contains(&&**n) => false,
        ExprKind::Attr { name, .. } if update && &*name.name == "update" => true,
        _ => return,
    };
    if !args.iter().any(|a| a.name.is_some()) || args.iter().any(|a| matches!(a.value.kind, ExprKind::Star(_))) {
        return;
    }
    let items = std::mem::take(args).into_iter().map(|a| match a.name {
        Some(n) if &*n.name == "**" => (None, a.value),
        Some(n) => (Some(Expr { kind: ExprKind::Str(n.name.into()), span: n.span }), a.value),
        None if call => (None, a.value),
        None => (None, crate::decorate::call(crate::decorate::name("dict", span), vec![a.value], span)),
    });
    let dict = ExprKind::Dict(items.collect());
    match call {
        true => args.push(Arg { name: None, value: Expr { kind: dict, span } }),
        false => e.kind = dict,
    }
}

fn block(b: &mut Block, top: bool) {
    let mut attrs = Attrs::default();
    for s in b.iter() {
        let StmtKind::Assign { targets, .. } = &s.kind else { continue };
        for t in targets {
            let ExprKind::Attr { obj, name, .. } = &t.kind else { continue };
            let ExprKind::Name(f) = &obj.kind else { continue };
            if b.iter().any(|s| matches!(&s.kind, StmtKind::Func(g) if g.name.name == *f)) {
                attrs.insert((f.clone(), name.name.clone()), format!("__{f}_{}", name.name).into());
            }
        }
    }
    if !attrs.is_empty() {
        let mut read = |e: &mut Expr| plain(e, &attrs);
        rewrite(b, &mut read);
        methods(b, &mut |m| rewrite(&mut m.body, &mut read));
        if top {
            functions(b, &mut |f| globals(f, &attrs));
        } else {
            first(b, &attrs);
        }
    }
    for s in b {
        inside(s);
    }
}

/// `wrapper` uses the variable, so `wrapper.calls = 0` has to come before its `def`.
fn first(b: &mut Block, attrs: &Attrs) {
    fn fixed(e: &Expr) -> bool {
        let mut yes = !matches!(e.kind, ExprKind::Name(_) | ExprKind::Call { .. } | ExprKind::Lambda { .. });
        scan::each_child(e, &mut |c| yes = yes && fixed(c));
        yes
    }
    let is_start = |s: &Stmt| match &s.kind {
        StmtKind::Assign { targets, value } => matches!(&targets[..], [Expr { kind: ExprKind::Name(n), .. }] if attrs.values().any(|v| v == n)) && fixed(value),
        _ => false,
    };
    let (starts, rest): (Vec<_>, Vec<_>) = std::mem::take(b).into_iter().partition(is_start);
    b.extend(starts);
    b.extend(rest);
}

/// `deco` is a copy of a decorator for the function `f` of the module. What its wrapper keeps goes into variables of the
/// module, which `attrs` learns.
pub fn of_decorated(deco: &mut FuncDef, f: &Name, attrs: &mut Attrs) -> Vec<Name> {
    let mut found: Vec<(Name, Name)> = vec![];
    kept(&deco.body, &mut |old, attr| {
        if found.iter().all(|f| f.0 != old) {
            let at = (f.clone(), attr.into());
            let own: Name = format!("__{f}_{attr}").into();
            // Of two decorators the upper one counts, which comes last.
            let own = if attrs.contains_key(&at) { format!("{own}.{}", deco.name.name).into() } else { own };
            attrs.insert(at, own.clone());
            found.push((old, own));
        }
    });
    if found.is_empty() {
        return vec![];
    }
    let renamed = |n: &Name| found.iter().find(|f| f.0 == *n).map(|f| f.1.clone());
    rewrite(&mut deco.body, &mut |e| {
        if let ExprKind::Name(n) = &mut e.kind {
            if let Some(new) = renamed(n) {
                *n = new;
            }
        }
    });
    let all: Attrs = found.iter().map(|f| ((f.0.clone(), f.0.clone()), f.1.clone())).collect();
    fn every(f: &mut FuncDef, all: &Attrs) {
        f.body.iter_mut().for_each(|s| every_in(s, all));
        globals(f, all);
    }
    fn every_in(s: &mut Stmt, all: &Attrs) {
        match &mut s.kind {
            StmtKind::Func(f) => every(Rc::make_mut(f), all),
            _ => crate::decorate::blocks_mut(s, &mut |b| b.iter_mut().for_each(|s| every_in(s, all))),
        }
    }
    every(deco, &all);
    found.into_iter().map(|f| f.1).collect()
}

/// Calls `f` for every variable `__wrapper_calls` that stands for `wrapper.calls`, with `calls`.
fn kept(b: &Block, f: &mut dyn FnMut(Name, &str)) {
    for s in b {
        if let StmtKind::Func(w) = &s.kind {
            let front = format!("__{}_", w.name.name);
            changed(b, &mut |t| {
                if let ExprKind::Name(n) = &t.kind {
                    if let Some(attr) = n.strip_prefix(&*front) {
                        f(n.clone(), attr);
                    }
                }
            });
            kept(&w.body, f);
        }
        scan::child_blocks(s).for_each(|b| kept(b, f));
    }
}

/// `add.calls` in the module is the variable of `attrs`.
pub fn everywhere(b: &mut Block, attrs: &Attrs) {
    if !attrs.is_empty() {
        let mut read = |e: &mut Expr| plain(e, attrs);
        rewrite(b, &mut read);
        methods(b, &mut |m| rewrite(&mut m.body, &mut read));
        functions(b, &mut |f| globals(f, attrs));
    }
}

fn inside(s: &mut Stmt) {
    let has = |f: &FuncDef| f.body.iter().any(|s| matches!(s.kind, StmtKind::Func(_)));
    let func = |f: &mut Rc<FuncDef>| {
        if has(f) {
            block(&mut Rc::make_mut(f).body, false);
        }
    };
    match &mut s.kind {
        StmtKind::Func(f) => func(f),
        StmtKind::Class(c) if c.methods.iter().any(|m| has(m)) => Rc::make_mut(c).methods.iter_mut().for_each(func),
        _ => crate::decorate::blocks_mut(s, &mut |b| b.iter_mut().for_each(inside)),
    }
}

/// `f.x` is the variable `__f_x`.
fn plain(e: &mut Expr, attrs: &Attrs) {
    let ExprKind::Attr { obj, name, .. } = &e.kind else { return };
    let ExprKind::Name(f) = &obj.kind else { return };
    if let Some(v) = attrs.get(&(f.clone(), name.name.clone())) {
        e.kind = ExprKind::Name(v.clone());
    }
}

/// Calls `f` for every function of the module.
fn functions(b: &mut Block, f: &mut dyn FnMut(&mut FuncDef)) {
    methods(b, f);
    for s in b {
        match &mut s.kind {
            StmtKind::Func(g) => f(Rc::make_mut(g)),
            _ => crate::decorate::blocks_mut(s, &mut |b| functions(b, f)),
        }
    }
}

pub fn methods(b: &mut Block, f: &mut dyn FnMut(&mut FuncDef)) {
    for s in b {
        if let StmtKind::Class(c) = &mut s.kind {
            Rc::make_mut(c).methods.iter_mut().for_each(|m| f(Rc::make_mut(m)));
        }
    }
}

/// A function that changes one of the variables says so.
fn globals(f: &mut FuncDef, attrs: &Attrs) {
    let mut names: Vec<Ident> = vec![];
    changed(&f.body, &mut |t| {
        if let ExprKind::Name(n) = &t.kind {
            if attrs.values().any(|v| v == n) && names.iter().all(|m| m.name != *n) {
                names.push(ident(n.clone(), t.span));
            }
        }
    });
    if let Some(span) = names.first().map(|n| n.span) {
        f.body.insert(0, Stmt { kind: StmtKind::Global(names), span });
    }
}

/// The targets of all assignments.
fn changed(b: &Block, f: &mut dyn FnMut(&Expr)) {
    for s in b {
        match &s.kind {
            StmtKind::Assign { targets, .. } => targets.iter().for_each(&mut *f),
            StmtKind::AugAssign { target, .. } => f(target),
            _ => scan::child_blocks(s).for_each(|b| changed(b, f)),
        }
    }
}
