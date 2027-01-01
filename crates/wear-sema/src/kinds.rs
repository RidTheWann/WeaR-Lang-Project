//! Classes that a program keeps in variables and asks for later: `except errors as e:` where `errors` is a parameter,
//! `NUMBER = (int, float)` and `isinstance(x, NUMBER)`.
//!
//! A tuple of classes that a module names once stands in place of its name, so the compiler still knows the types.
//! A handler for a variable takes every error, asks for its class, and passes on what it does not want:
//!
//! ```text
//! try: ...                       try: ...
//! except errors as e: a          except Exception as e:
//! except KeyError: b                 if isinstance(e, errors): a
//!                                    else:
//!                                        try: raise
//!                                        except KeyError: b
//! ```

use crate::decorate::{blocks_mut, call, exprs_mut, ident, name, named_type, rewrite_expr, stmt};
use crate::scan::{self, Name};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// The module has something of its own with this name.
pub fn defines(body: &Block, n: &str) -> bool {
    let mut times: HashMap<Name, usize> = HashMap::new();
    count(body, &mut times);
    times.contains_key(n) || declares(body, n)
}

fn declares(b: &Block, n: &str) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Func(f) => &*f.name.name == n || declares(&f.body, n),
        StmtKind::Class(c) => &*c.name.name == n || c.methods.iter().any(|m| declares(&m.body, n)),
        _ => scan::child_blocks(s).into_iter().any(|b| declares(b, n)),
    })
}

pub fn module(body: &mut Block) {
    let mut times: HashMap<Name, usize> = HashMap::new();
    count(body, &mut times);
    let mut consts: HashMap<Name, Vec<Expr>> = HashMap::new();
    for s in body.iter() {
        let StmtKind::Assign { targets, value } = &s.kind else { continue };
        let ([Expr { kind: ExprKind::Name(n), .. }], ExprKind::Tuple(parts)) = (&targets[..], &value.kind) else { continue };
        if times.get(n) == Some(&1) && !parts.is_empty() && parts.iter().all(|p| path(p).is_some_and(|p| !times.contains_key(&p[0].name))) {
            consts.insert(n.clone(), parts.clone());
        }
    }
    let mut vars: HashSet<Name> = HashSet::new();
    for s in body.iter() {
        if let StmtKind::Assign { targets, value } = &s.kind {
            // `Problem = ValueError` is another name for the class.
            if path(value).is_none() {
                let mut names = vec![];
                targets.iter().for_each(|t| scan::target_names(t, &mut names));
                vars.extend(names.into_iter().map(|n| n.0));
            }
        }
    }
    let mut classes = HashMap::new();
    for s in body.iter() {
        if let StmtKind::Class(c) = &s.kind {
            classes.insert(c.name.name.clone(), c.fields.iter().map(|f| f.name.name.clone()).chain(c.consts.iter().map(|c| c.0.name.clone())).collect());
        }
    }
    let pass = Pass { consts, classes, taken: times.into_keys().collect(), tables: Cell::new(false) };
    pass.block(body, &vars);
    if pass.tables.get() {
        // `AREA[type(x)]`, `AREA.get(type(x), f)`
        let mut keys = |e: &mut Expr| match &mut e.kind {
            ExprKind::Index { index, .. } if asks_type(index) => name_of(index),
            ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Attr { name, .. } if &*name.name == "get") => {
                args.iter_mut().take(1).filter(|a| asks_type(&a.value)).for_each(|a| name_of(&mut a.value));
            }
            ExprKind::Compare(a, ops) if asks_type(a) && matches!(&ops[..], [(CmpOp::In | CmpOp::NotIn, Expr { kind: ExprKind::Name(_), .. })]) => name_of(a),
            _ => {}
        };
        crate::decorate::rewrite(body, &mut keys);
        for s in body.iter_mut() {
            if let StmtKind::Class(c) = &mut s.kind {
                Rc::make_mut(c).methods.iter_mut().for_each(|m| crate::decorate::rewrite(&mut Rc::make_mut(m).body, &mut keys));
            }
        }
    }
}

/// How often each name gets a value anywhere in the file.
fn count(b: &Block, out: &mut HashMap<Name, usize>) {
    let mut add = |n: &Name| *out.entry(n.clone()).or_default() += 1;
    for s in b {
        let mut names = vec![];
        match &s.kind {
            StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| scan::target_names(t, &mut names)),
            StmtKind::AugAssign { target, .. } | StmtKind::Decl { target, .. } | StmtKind::For { target, .. } => scan::target_names(target, &mut names),
            StmtKind::Func(f) => f.params.iter().for_each(|p| add(&p.name.name)),
            StmtKind::Class(c) => c.methods.iter().flat_map(|m| &m.params).for_each(|p| add(&p.name.name)),
            StmtKind::Try { handlers, .. } => handlers.iter().filter_map(|h| h.name.as_ref()).for_each(|n| add(&n.name)),
            _ => {}
        }
        names.iter().for_each(|n| add(&n.0));
    }
    for s in b {
        match &s.kind {
            StmtKind::Func(f) => count(&f.body, out),
            StmtKind::Class(c) => c.methods.iter().for_each(|m| count(&m.body, out)),
            _ => {}
        }
        scan::child_blocks(s).into_iter().for_each(|b| count(b, out));
    }
}

/// `ValueError`, `json.JSONDecodeError`
fn path(e: &Expr) -> Option<Vec<Ident>> {
    match &e.kind {
        ExprKind::Name(n) => Some(vec![ident(n.clone(), e.span)]),
        ExprKind::Attr { obj, name, optional: false } => {
            let mut p = path(obj)?;
            p.push(name.clone());
            Some(p)
        }
        _ => None,
    }
}

fn value(path: &[Ident]) -> Expr {
    let mut e = name(&path[0].name, path[0].span);
    for p in &path[1..] {
        e = Expr { span: Span { hi: p.span.hi, ..e.span }, kind: ExprKind::Attr { obj: Box::new(e), name: p.clone(), optional: false } };
    }
    e
}

/// `type(x)`
fn asks_type(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Call { callee, args } if args.len() == 1 && matches!(&callee.kind, ExprKind::Name(n) if &**n == "type"))
}

/// `T` becomes `T.__name__`.
fn name_of(t: &mut Expr) {
    let class = std::mem::replace(t, Expr { kind: ExprKind::None, span: t.span });
    *t = Expr { span: class.span, kind: ExprKind::Attr { name: ident("__name__", class.span), obj: Box::new(class), optional: false } };
}

/// `ValueError`, as the library names its errors.
fn is_error(n: &str) -> bool {
    n.ends_with("Error") || matches!(n, "Exception" | "BaseException" | "StopIteration" | "StopAsyncIteration" | "KeyboardInterrupt" | "SystemExit")
}

struct Pass {
    consts: HashMap<Name, Vec<Expr>>,
    /// The fields of the classes of the module.
    classes: HashMap<Name, HashSet<Name>>,
    /// Names that some code gives a value.
    taken: HashSet<Name>,
    /// Some dict has classes as keys.
    tables: Cell<bool>,
}

impl Pass {
    fn block(&self, b: &mut Block, vars: &HashSet<Name>) {
        for s in b.iter_mut() {
            exprs_mut(s, &mut |e| self.asked(e));
            match &mut s.kind {
                StmtKind::Func(f) => self.function(f, vars),
                StmtKind::Class(c) => {
                    let c = Rc::make_mut(c);
                    c.consts.iter_mut().for_each(|c| self.asked(&mut c.2));
                    c.fields.iter_mut().filter_map(|f| f.default.as_mut()).for_each(|e| self.asked(e));
                    c.methods.iter_mut().for_each(|m| self.function(m, vars));
                }
                StmtKind::For { target, .. } => {
                    let mut names = vec![];
                    scan::target_names(target, &mut names);
                    let vars = vars.iter().cloned().chain(names.into_iter().map(|n| n.0)).collect();
                    blocks_mut(s, &mut |b| self.block(b, &vars));
                }
                _ => blocks_mut(s, &mut |b| self.block(b, vars)),
            }
            if let StmtKind::Try { handlers, .. } = &mut s.kind {
                handlers.iter_mut().for_each(|h| self.named(h));
                self.handlers(handlers, vars);
            }
        }
    }

    fn function(&self, f: &mut Rc<FuncDef>, vars: &HashSet<Name>) {
        let f = Rc::make_mut(f);
        let params: Vec<Name> = f.params.iter().map(|p| p.name.name.clone()).collect();
        let own = scan::plain_locals(&f.body, &params, true);
        let vars = vars.iter().cloned().chain(params).chain(own.into_keys()).collect();
        self.block(&mut f.body, &vars);
    }

    fn asked(&self, e: &mut Expr) {
        rewrite_expr(e, &mut |e| {
            self.question(e);
            self.table(e);
        });
    }

    /// `isinstance(x, NUMBER)`
    fn question(&self, e: &mut Expr) {
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        let ([_, Arg { name: None, value }], ExprKind::Name(f)) = (&mut args[..], &callee.kind) else { return };
        if !matches!(&**f, "isinstance" | "issubclass") {
            return;
        }
        let found = |e: &Expr| if let ExprKind::Name(n) = &e.kind { self.consts.get(n).cloned() } else { None };
        if let Some(parts) = found(value) {
            value.kind = ExprKind::Tuple(parts);
        } else if let ExprKind::Tuple(xs) = &mut value.kind {
            *xs = xs.drain(..).flat_map(|x| found(&x).unwrap_or_else(|| vec![x])).collect();
        }
    }

    /// `{int: "number", Circle: "shape"}`: `type(x)` is the name of the class, so the names are the keys.
    fn table(&self, e: &mut Expr) {
        let ExprKind::Dict(entries) = &mut e.kind else { return };
        let of_library = |n: &Name| !self.taken.contains(n) && (crate::check::exprs::is_basic_type(n) || is_error(n));
        let is_class = |k: &Expr| matches!(&k.kind, ExprKind::Name(n) if self.classes.contains_key(n) || of_library(n));
        let is_type = |k: &Expr| is_class(k) || asks_type(k);
        if entries.iter().any(|(k, _)| k.as_ref().is_some_and(is_class)) && entries.iter().all(|(k, _)| k.as_ref().is_some_and(is_type)) {
            entries.iter_mut().filter_map(|(k, _)| k.as_mut()).for_each(name_of);
            self.tables.set(true);
        }
    }

    /// `except PROBLEMS:`
    fn named(&self, h: &mut Handler) {
        let types = std::mem::take(&mut h.types);
        for t in types {
            let parts = match &t.kind {
                TypeExprKind::Name { path, args } if path.len() == 1 && args.is_empty() => self.consts.get(&path[0].name),
                _ => None,
            };
            match parts {
                Some(parts) => h.types.extend(parts.iter().filter_map(path).map(|path| TypeExpr { kind: TypeExprKind::Name { path, args: vec![] }, span: t.span })),
                None => h.types.push(t),
            }
        }
    }

    /// The variable, field or class attribute that this names.
    fn variable(&self, t: &TypeExpr, vars: &HashSet<Name>) -> bool {
        let TypeExprKind::Name { path, args } = &t.kind else { return false };
        args.is_empty() && (vars.contains(&path[0].name) || path.len() == 2 && self.classes.get(&path[0].name).is_some_and(|c| c.contains(&path[1].name)))
    }

    fn handlers(&self, hs: &mut Vec<Handler>, vars: &HashSet<Name>) {
        let Some(at) = hs.iter().position(|h| h.types.iter().any(|t| self.variable(t, vars))) else { return };
        let mut rest = hs.split_off(at + 1);
        let Some(mut h) = hs.pop() else { return };
        self.handlers(&mut rest, vars);
        let span = h.types[0].span;
        let var = h.name.clone().unwrap_or_else(|| ident("__caught", span));
        let mut kinds: Vec<Expr> = vec![];
        for t in &h.types {
            if let TypeExprKind::Name { path, .. } = &t.kind {
                kinds.push(value(path));
            }
        }
        let kinds = if kinds.len() == 1 { kinds.remove(0) } else { Expr { kind: ExprKind::Tuple(kinds), span } };
        let test = call(name("isinstance", span), vec![name(&var.name, span), kinds], span);
        let again = stmt(StmtKind::Raise(None, None), span);
        let other = if rest.is_empty() { again } else { stmt(StmtKind::Try { body: vec![again], handlers: rest, orelse: None, finally: None }, span) };
        let body = std::mem::take(&mut h.body);
        h.types = vec![named_type("Exception", span)];
        h.name = Some(var);
        h.body = vec![stmt(StmtKind::If { branches: vec![(test, body)], orelse: Some(vec![other]) }, span)];
        hs.push(h);
    }
}
