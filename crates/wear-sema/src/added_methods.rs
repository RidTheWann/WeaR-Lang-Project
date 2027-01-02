//! A class decorator that changes the class it gets:
//!
//! ```text
//! def counted(cls):                        class Job:
//!     first = cls.__init__                     count = 0
//!     def init(self, *args, **kwargs):         def __init__(self, name):
//!         first(self, *args, **kwargs)   =>        self.name = name
//!         cls.count += 1                           Job.count += 1
//!     cls.__init__ = init
//!     cls.count = 0                        def counted(cls):
//!     return cls                               return cls
//!
//! @counted
//! class Job:
//!     def __init__(self, name): self.name = name
//! ```
//!
//! Every class that the decorator stands at gets the methods and values in its body, so the compiler knows them. The
//! decorator is still called: whatever else it does stays in it. Where something does not fit, all stays as it was.

use crate::decorate::{attr, call, each_block, ident, name, rewrite, rewrite_expr, stmt};
use crate::scan::{self, Name};
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

pub fn module(body: &mut Block) {
    let mut wanted: Vec<Name> = vec![];
    for s in body.iter() {
        let StmtKind::Class(c) = &s.kind else { continue };
        for d in &c.decorators {
            if let Some(n) = function(d) {
                if !wanted.contains(n) {
                    wanted.push(n.clone());
                }
            }
        }
    }
    for n in wanted {
        change(body, &n);
    }
}

/// The function of `@f` and `@f(...)`
fn function(d: &Decorator) -> Option<&Name> {
    match &d.expr.kind {
        ExprKind::Name(n) => Some(n),
        ExprKind::Call { callee, .. } => if let ExprKind::Name(n) = &callee.kind { Some(n) } else { None },
        _ => None,
    }
}

/// What the decorator does to the class.
struct Plan {
    cls: Name,
    /// Functions of its body, lambdas included, under the names that the class gets them by
    methods: Vec<(Ident, FuncDef)>,
    values: Vec<(Ident, Expr)>,
    /// `first = cls.__init__`
    before: HashMap<Name, Ident>,
    /// Statements that are done when the classes have all of that
    done: HashSet<Span>,
}

fn change(body: &mut Block, n: &Name) -> Option<()> {
    let mut all = body.iter().filter_map(|s| if let StmtKind::Func(f) = &s.kind { (f.name.name == *n).then(|| f.clone()) } else { None });
    let (f, None) = (all.next()?, all.next()) else { return None };
    if f.cls.is_some() || !f.decorators.is_empty() || used_elsewhere(body, n) {
        return None;
    }
    let mut out = vec![];
    let mut done = HashSet::default();
    for (i, s) in body.iter().enumerate() {
        let StmtKind::Class(c) = &s.kind else { continue };
        let places: Vec<usize> = (0..c.decorators.len()).filter(|k| function(&c.decorators[*k]) == Some(n)).collect();
        let [at] = places[..] else {
            if places.is_empty() { continue } else { return None }
        };
        let (inner, given) = applied(&f, &c.decorators[at])?;
        let plan = plan(&inner, &given)?;
        if plan.methods.is_empty() && plan.values.is_empty() {
            return None;
        }
        out.push((i, apply(c, &plan)?));
        done.extend(plan.done);
    }
    for (i, c) in out {
        body[i].kind = StmtKind::Class(Rc::new(c));
    }
    for s in body.iter_mut() {
        if let StmtKind::Func(g) = &mut s.kind {
            if g.name.name == *n {
                let g = Rc::make_mut(g);
                strip(&mut g.body, &done);
            }
        }
    }
    Some(())
}

fn strip(b: &mut Block, done: &HashSet<Span>) {
    b.retain(|s| !done.contains(&s.span));
    for s in b {
        if let StmtKind::Func(f) = &mut s.kind {
            strip(&mut Rc::make_mut(f).body, done);
        }
    }
}

/// `P = deco(P)`, a class inside a function, or the name of something else as well
fn used_elsewhere(body: &mut Block, n: &Name) -> bool {
    let mut found = scan::writes(body).names.contains_key(n);
    let mut top = true;
    each_block(body, &mut |b| {
        for s in b.iter_mut() {
            if let (StmtKind::Class(c), false) = (&s.kind, top) {
                found |= c.decorators.iter().any(|d| function(d) == Some(n));
            }
            if let StmtKind::Func(f) = &s.kind {
                found |= f.decorators.iter().any(|d| function(d) == Some(n));
            }
            found |= scan::stmt_exprs(s).any(|e| scan::mentions(e, n));
        }
        top = false;
    });
    found
}

/// The function that gets the class, and what `@tagged("red")` gives for the parameters of the function around it.
fn applied(f: &Rc<FuncDef>, d: &Decorator) -> Option<(Rc<FuncDef>, HashMap<Name, Expr>)> {
    let ExprKind::Call { args, .. } = &d.expr.kind else { return Some((f.clone(), HashMap::default())) };
    let [inside @ .., Stmt { kind: StmtKind::Return(Some(Expr { kind: ExprKind::Name(r), .. })), .. }] = &f.body[..] else { return None };
    let inner = match inside {
        [Stmt { kind: StmtKind::Func(g), .. }] | [Stmt { kind: StmtKind::Expr(Expr { kind: ExprKind::Str(_), .. }), .. }, Stmt { kind: StmtKind::Func(g), .. }] if g.name.name == *r => g,
        _ => return None,
    };
    let mut given = HashMap::default();
    let mut by_place = args.iter().filter(|a| a.name.is_none());
    for p in &f.params {
        if p.star || p.rest {
            return None;
        }
        let named = args.iter().find(|a| a.name.as_ref().is_some_and(|n| n.name == p.name.name));
        let next = if p.named || named.is_some() { None } else { by_place.next() };
        let value = named.or(next).map(|a| &a.value).or(p.default.as_ref())?;
        if !steady(value) {
            return None;
        }
        given.insert(p.name.name.clone(), value.clone());
    }
    (by_place.next().is_none() && args.len() <= f.params.len()).then(|| (inner.clone(), given))
}

/// Gives the same wherever it stands.
fn steady(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None | ExprKind::Name(_) => true,
        ExprKind::Unary(_, x) => steady(x),
        ExprKind::Tuple(xs) => xs.iter().all(steady),
        _ => false,
    }
}

fn plan(f: &FuncDef, given: &HashMap<Name, Expr>) -> Option<Plan> {
    let [Param { name: cls, default: None, star: false, rest: false, .. }] = &f.params[..] else { return None };
    let cls = &cls.name;
    let [body @ .., Stmt { kind: StmtKind::Return(Some(Expr { kind: ExprKind::Name(r), .. })), .. }] = &f.body[..] else { return None };
    if r != cls || f.is_async || !f.decorators.is_empty() {
        return None;
    }
    let mut p = Plan { cls: cls.clone(), methods: vec![], values: vec![], before: HashMap::default(), done: HashSet::default() };
    let functions: HashMap<Name, (&Rc<FuncDef>, Span)> = body.iter().filter_map(|s| if let StmtKind::Func(g) = &s.kind { Some((g.name.name.clone(), (g, s.span))) } else { None }).collect();
    let locals = scan::writes(&f.body).names;
    for s in body {
        let set = match &s.kind {
            StmtKind::Assign { targets, value } => match &targets[..] {
                [Expr { kind: ExprKind::Attr { obj, name, .. }, .. }] if is(obj, cls) => Some((name.clone(), value)),
                // `first = cls.__init__`
                [Expr { kind: ExprKind::Name(n), .. }] => {
                    if let (ExprKind::Attr { obj, name, .. }, Some(1)) = (&value.kind, locals.get(n)) {
                        if is(obj, cls) {
                            p.before.insert(n.clone(), name.clone());
                            p.done.insert(s.span);
                        }
                    }
                    None
                }
                _ => None,
            },
            // `setattr(cls, "area", area)`
            StmtKind::Expr(Expr { kind: ExprKind::Call { callee, args }, .. }) if is(callee, "setattr") => match &args[..] {
                [o, Arg { value: Expr { kind: ExprKind::Str(n), span }, .. }, v] if is(&o.value, cls) => Some((ident(&**n, *span), &v.value)),
                _ => None,
            },
            _ => None,
        };
        let Some((to, value)) = set else { continue };
        p.done.insert(s.span);
        let (value, kind) = match &value.kind {
            ExprKind::Call { callee, args } => match (&callee.kind, &args[..]) {
                (ExprKind::Name(k), [a]) if matches!(&**k, "property" | "staticmethod") && a.name.is_none() => (&a.value, Some(k)),
                _ => (value, None),
            },
            _ => (value, None),
        };
        let mut m = match &value.kind {
            ExprKind::Name(g) if functions.contains_key(g) => {
                let (g, at) = functions[g];
                p.done.insert(at);
                (**g).clone()
            }
            ExprKind::Lambda { params, body } => {
                let body = match body {
                    LambdaBody::Expr(e) => vec![stmt(StmtKind::Return(Some((**e).clone())), e.span)],
                    LambdaBody::Block(b) => (**b).clone(),
                };
                let mut m = Rc::unwrap_or_clone(crate::decorate::method(&to.name, params.clone(), None, body, value.span));
                m.name = to.clone();
                m
            }
            _ if kind.is_some() => return None,
            _ => {
                let free = scan::free_in_expr(value);
                let mut v = value.clone();
                rewrite_expr(&mut v, &mut |e| fill(e, given));
                if free.iter().any(|n| locals.contains_key(n) || functions.contains_key(n) || n == cls) {
                    return None;
                }
                p.values.push((to, v));
                continue;
            }
        };
        if m.is_async || m.cls.is_some() {
            return None;
        }
        // `@wraps(first)` only hands on the name.
        m.decorators.retain(|d| !matches!(&*d.path(), "wraps" | "functools.wraps"));
        m.decorators.extend(kind.map(|k| Decorator { expr: name(k, to.span), span: to.span }));
        let inside = scan::writes(&m.body).names;
        let own = |n: &Name| inside.contains_key(n) || m.params.iter().any(|q| q.name.name == *n);
        let hidden = given.values().any(|v| scan::free_in_expr(v).iter().any(own));
        if own(cls) || hidden || given.keys().any(own) || p.before.keys().any(own) {
            return None;
        }
        let free = scan::free_names(&m.params, &m.body);
        let outer = |n: &Name| (locals.contains_key(n) || functions.contains_key(n)) && !inside.contains_key(n) && !p.before.contains_key(n);
        if free.iter().any(outer) || shares(&m.body) {
            return None;
        }
        if !given.is_empty() {
            rewrite(&mut m.body, &mut |e| fill(e, given));
        }
        m.name = Ident { name: to.name.clone(), span: m.name.span };
        p.methods.push((to, m));
    }
    // What is gone may be used by nothing that stays.
    let gone: Vec<&Name> = functions.iter().filter(|(_, g)| p.done.contains(&g.1)).map(|g| g.0).chain(p.before.keys()).collect();
    let stays = |s: &&Stmt| !p.done.contains(&s.span);
    let mut names = HashSet::default();
    for s in body.iter().filter(stays) {
        scan::used_names(std::slice::from_ref(s).to_vec().as_ref(), &mut names);
    }
    if gone.iter().any(|n| names.contains(*n)) {
        return None;
    }
    Some(p)
}

fn is(e: &Expr, n: &str) -> bool {
    matches!(&e.kind, ExprKind::Name(m) if &**m == n)
}

fn fill(e: &mut Expr, given: &HashMap<Name, Expr>) {
    if let ExprKind::Name(n) = &e.kind {
        if let Some(v) = given.get(n) {
            e.kind = v.kind.clone();
        }
    }
}

/// The class with what the decorator gives it.
fn apply(class: &ClassDef, p: &Plan) -> Option<ClassDef> {
    let mut c = class.clone();
    let here = c.name.name.clone();
    for (to, value) in &p.values {
        c.fields.retain(|f| f.name.name != to.name);
        c.fields.push(FieldDef { name: to.clone(), ty: None, default: Some(value.clone()) });
    }
    for (to, m) in &p.methods {
        let mut m = m.clone();
        let of_class = m.decorators.iter().any(|d| d.path() == "staticmethod");
        if !of_class {
            as_self(&mut m)?;
        }
        rewrite(&mut m.body, &mut |e| {
            if is(e, &p.cls) {
                e.kind = ExprKind::Name(here.clone());
            }
        });
        let uses: Vec<(&Name, &Ident)> = p.before.iter().filter(|(n, _)| scan::free_names(&m.params, &m.body).contains(*n)).collect();
        for (alias, of) in uses {
            earlier(&mut c, &mut m, alias, of, *of.name == *to.name)?;
        }
        c.methods.retain(|f| f.name.name != to.name);
        c.methods.push(Rc::new(m));
    }
    Some(c)
}

/// The object is called `self` in methods.
fn as_self(m: &mut FuncDef) -> Option<()> {
    let first = m.params.first().filter(|q| !q.star && !q.rest && !q.named)?.name.name.clone();
    if &*first != "self" {
        if scan::writes(&m.body).names.contains_key("self") || scan::free_names(&m.params, &m.body).contains("self") {
            return None;
        }
        rewrite(&mut m.body, &mut |e| {
            if is(e, &first) {
                e.kind = ExprKind::Name("self".into());
            }
        });
        m.params[0].name.name = "self".into();
    }
    Some(())
}

/// `first(self, *args, **kwargs)` with the method that the class had before.
fn earlier(c: &mut ClassDef, m: &mut FuncDef, alias: &Name, of: &Ident, replaces: bool) -> Option<()> {
    let old = c.methods.iter().position(|f| f.name.name == of.name);
    let old_def = old.map(|i| c.methods[i].clone());
    if old_def.as_ref().is_some_and(|f| !f.decorators.is_empty() || f.cls.is_some()) {
        return None;
    }
    let data = c.decorators.iter().any(|d| matches!(&*d.path(), "dataclass" | "dataclasses.dataclass"));
    if old.is_none() && data {
        return None;
    }
    // Every use is a call with the object first.
    let (mut uses, mut calls) = (0, 0);
    rewrite(&mut m.body, &mut |e| {
        uses += usize::from(is(e, alias));
        if let ExprKind::Call { callee, args } = &e.kind {
            calls += usize::from(is(callee, alias) && args.first().is_some_and(|a| a.name.is_none() && is(&a.value, "self")));
        }
    });
    if uses != calls {
        return None;
    }
    if let Some(old) = old_def.as_ref().filter(|_| replaces) {
        hand_on(m, old, alias);
    }
    if &*of.name == "__init__" && replaces {
        // `self.name = name` belongs into the `__init__` itself.
        let at = m.body.iter().position(|s| matches!(&s.kind, StmtKind::Expr(Expr { kind: ExprKind::Call { callee, .. }, .. }) if is(callee, alias)));
        let Some(at) = at.filter(|_| calls == 1) else { return None };
        let instead = match &old_def {
            Some(old) => {
                let mut old = (**old).clone();
                as_self(&mut old)?;
                if scan::returns_value(&old.body) || has_return(&old.body) || !same_call(&m.body[at], &old.params) {
                    return None;
                }
                let names = |f: &FuncDef| scan::writes(&f.body).names.into_keys().collect::<HashSet<Name>>();
                let (a, b) = (names(m), names(&old));
                let clash = |n: &Name| a.contains(n) || m.params.iter().any(|q| q.name.name == *n && !old.params.iter().any(|o| o.name.name == *n));
                if b.iter().any(clash) || old.params.iter().any(|q| a.contains(&q.name.name)) {
                    return None;
                }
                old.body
            }
            None if c.base.is_none() => {
                m.params.retain(|q| !q.star && !q.rest);
                vec![stmt(StmtKind::Pass, m.span)].into()
            }
            None => {
                let StmtKind::Expr(x) = &m.body[at].kind else { return None };
                let mut x = x.clone();
                over(&mut x, of);
                vec![stmt(StmtKind::Expr(x), m.body[at].span)].into()
            }
        };
        m.body.splice(at..=at, instead);
        return Some(());
    }
    let given = match &old_def {
        Some(old) if replaces => {
            let mut old = (**old).clone();
            let n: Name = format!("{}@{}", of.name, c.methods.len()).into();
            old.name.name = n.clone();
            c.methods.push(Rc::new(old));
            Some(n)
        }
        Some(_) => Some(of.name.clone()),
        None => None,
    };
    rewrite(&mut m.body, &mut |e| {
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        if is(callee, alias) {
            match &given {
                Some(n) => {
                    **callee = attr("self", &ident(n.clone(), callee.span), callee.span);
                    args.remove(0);
                }
                None => over(e, of),
            }
        }
    });
    Some(())
}

/// `first(self, x)` as `super().area(x)`
fn over(e: &mut Expr, of: &Ident) {
    if let ExprKind::Call { callee, args } = &mut e.kind {
        let at = callee.span;
        let obj = Box::new(call(name("super", at), vec![], at));
        callee.kind = ExprKind::Attr { obj, name: ident(of.name.clone(), at), optional: false };
        args.remove(0);
    }
}

/// `def init(self, *args, **kwargs): first(self, *args, **kwargs)` takes what the first one takes.
fn hand_on(m: &mut FuncDef, old: &FuncDef, alias: &Name) {
    // The parser leaves `**kwargs` out at first.
    let Some(at) = m.params.iter().position(|q| q.star) else { return };
    let (star, rest) = match &m.params[at..] {
        [star] => (star.name.name.clone(), None),
        [star, rest @ Param { rest: true, .. }] => (star.name.name.clone(), Some(rest.name.name.clone())),
        _ => return,
    };
    // `def init(self, name, *args)` names the first ones itself.
    if at == 0 || old.params.len() < at || m.params[1..at].iter().zip(&old.params[1..]).any(|(a, b)| a.name.name != b.name.name) {
        return;
    }
    let first: Vec<Name> = m.params[..at].iter().map(|q| q.name.name.clone()).collect();
    if old.params.iter().any(|q| q.star || q.rest || q.named) {
        return;
    }
    let whole = |args: &[Arg]| match args.get(at..).unwrap_or_default() {
        [a, more @ ..] => {
            let same = match (more, &rest) {
                ([], None) => true,
                ([b], Some(rest)) => b.name.as_ref().is_some_and(|n| &*n.name == "**") && is(&b.value, rest),
                _ => false,
            };
            let begins = args.iter().zip(&first).all(|(a, n)| a.name.is_none() && is(&a.value, n));
            same && begins && matches!(&a.value.kind, ExprKind::Star(x) if is(x, &star))
        }
        _ => false,
    };
    let inside = scan::writes(&m.body).names;
    let own: Vec<Name> = old.params.iter().skip(at).map(|q| q.name.name.clone()).collect();
    let free = scan::free_names(&m.params, &m.body);
    let (mut uses, mut calls) = (0, 0);
    rewrite(&mut m.body, &mut |e| {
        uses += usize::from(is(e, &star) || rest.as_ref().is_some_and(|r| is(e, r)));
        if let ExprKind::Call { callee, args } = &e.kind {
            calls += usize::from(is(callee, alias) && whole(args));
        }
    });
    if calls == 0 || uses != (1 + usize::from(rest.is_some())) * calls || own.iter().any(|n| inside.contains_key(n) || free.contains(n)) {
        return;
    }
    rewrite(&mut m.body, &mut |e| {
        let span = e.span;
        if let ExprKind::Call { callee, args } = &mut e.kind {
            if is(callee, alias) {
                args.truncate(at);
                args.extend(own.iter().map(|n| Arg { name: None, value: name(n, span) }));
            }
        }
    });
    m.params.truncate(at);
    m.params.extend(old.params.iter().skip(at).cloned());
}

/// The call gives every parameter the value of the same name.
fn same_call(s: &Stmt, params: &[Param]) -> bool {
    let StmtKind::Expr(Expr { kind: ExprKind::Call { args, .. }, .. }) = &s.kind else { return false };
    args.len() == params.len() && args.iter().zip(params).all(|(a, p)| a.name.is_none() && is(&a.value, if &*p.name.name == "self" { "self" } else { &p.name.name }) && !p.star && !p.rest)
}

/// `nonlocal made`
fn shares(b: &Block) -> bool {
    b.iter().any(|s| matches!(s.kind, StmtKind::Nonlocal(_)) || scan::child_blocks(s).any(shares))
}

fn has_return(b: &Block) -> bool {
    b.iter().any(|s| matches!(s.kind, StmtKind::Return(_)) || scan::child_blocks(s).any(has_return))
}
