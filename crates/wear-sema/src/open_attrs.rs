//! `vars(x)`, `x.__dict__`, `dir(x)`, and `getattr`, `setattr`, `hasattr` with names that only the running program knows.
//!
//! If the program uses one of them, every class gets methods that go through its own fields; the checker writes what
//! they do (`check/attrs.rs`). An object is asked with its own class, so a base class sees the fields of its subclasses.
//!
//! ```text
//! class Config:                                   class Config:
//!     def __init__(self, **options):                  @more: dict = {}
//!         self.__dict__.update(options)      =>       def __init__(self, **options):
//!                                                         for k, v in dict(options).items(): setattr(self, k, v)
//!                                                     def __getattr__(self, name): return __more(self, name)
//! ```
//!
//! Such a class has a dict for the names that nobody knows when the program is compiled.

use crate::decorate::{blocks_mut, call, exprs_mut, ident, method, name, named_type, param, parts_mut, stmt};
use crate::modules::Loaded;
use crate::scan;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

/// The field with the names that no class declares.
pub const MORE: &str = "@more";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Attrs {
    Vars,
    Dir,
    Get,
    Set,
    Has,
}

impl Attrs {
    pub const ALL: [Attrs; 5] = [Attrs::Vars, Attrs::Dir, Attrs::Get, Attrs::Set, Attrs::Has];

    /// The method that a class gets.
    pub fn method(self) -> &'static str {
        match self {
            Attrs::Vars => "__vars",
            Attrs::Dir => "__dir",
            Attrs::Get => "__get_attr",
            Attrs::Set => "__set_attr",
            Attrs::Has => "__has_attr",
        }
    }

    /// What it calls.
    pub fn own(self) -> &'static str {
        match self {
            Attrs::Vars => "__own_vars",
            Attrs::Dir => "__own_dir",
            Attrs::Get => "__own_get",
            Attrs::Set => "__own_set",
            Attrs::Has => "__own_has",
        }
    }
}

/// `object.__setattr__(self, name, value)`: the attribute itself, past `__setattr__` of the class
pub const PUT: &str = "__own_put";
/// `x.__dict__` as an expression.
pub const DICT: &str = "__dict_of";
/// The value in [`MORE`]
pub const GET_MORE: &str = "__more_of";

/// Rewrites a module. True: it needs the methods.
pub fn module(body: &mut Block, diags: &mut Vec<Diag>) -> bool {
    let mut p = Pass { uses: false, outside: false, diags };
    for s in body.iter_mut() {
        if let StmtKind::Class(c) = &mut s.kind {
            let c = Rc::make_mut(c);
            let mut open = false;
            for m in &mut c.methods {
                // In those `self.__dict__[name]` is the field itself, see `attr_hooks`.
                if !uses(&m.body) || matches!(&*m.name.name, "__getattr__" | "__setattr__" | "__getattribute__") {
                    continue;
                }
                let m = Rc::make_mut(m);
                p.block(&mut m.body);
                open |= sets_own(&m.body);
            }
            if open && c.decorators.is_empty() && !c.is_struct && !has_getattr(c) {
                make_open(c);
            }
        }
    }
    p.block(body);
    let (uses, outside) = (p.uses, p.outside);
    if outside {
        // `class Record: pass`, `setattr(record, name, value)`
        for s in body.iter_mut() {
            let StmtKind::Class(c) = &mut s.kind else { continue };
            if c.fields.is_empty() && c.methods.is_empty() && c.consts.is_empty() && c.decorators.is_empty() && c.base.is_none() && !c.is_struct {
                make_open(Rc::make_mut(c));
            }
        }
    }
    uses
}

/// Words that show that `module` has something to do.
pub const WORDS: [&str; 6] = ["__dict__", "vars(", "dir(", "getattr(", "setattr(", "hasattr("];

/// Adds the methods to all classes of the program.
pub fn add(l: &mut Loaded) {
    for m in l.mods.iter_mut().filter(|m| !m.is_std) {
        for s in &mut m.ast.body {
            if let StmtKind::Class(c) = &mut s.kind {
                let c = Rc::make_mut(c);
                c.methods.extend(methods(c.name.span));
            }
        }
    }
}

pub fn methods(span: Span) -> Vec<Rc<FuncDef>> {
    let make = |a: Attrs| {
        let names: &[&str] = match a {
            Attrs::Vars | Attrs::Dir => &["self"],
            Attrs::Get | Attrs::Has => &["self", "key"],
            Attrs::Set => &["self", "key", "value"],
        };
        let run = call(name(a.own(), span), names.iter().map(|n| name(n, span)).collect(), span);
        let body = if a == Attrs::Set { StmtKind::Expr(run) } else { StmtKind::Return(Some(run)) };
        method(a.method(), names.iter().map(|n| param(*n, None, span)).collect(), None, vec![stmt(body, span)], span)
    };
    Attrs::ALL.into_iter().map(make).collect()
}

fn has_getattr(c: &ClassDef) -> bool {
    c.methods.iter().any(|m| &*m.name.name == "__getattr__")
}

fn make_open(c: &mut ClassDef) {
    let span = c.name.span;
    let empty = Expr { kind: ExprKind::Dict(vec![]), span };
    c.fields.push(FieldDef { name: ident(MORE, span), ty: Some(named_type("dict", span)), default: Some(empty) });
    let get = call(name(GET_MORE, span), vec![name("self", span), name("name", span)], span);
    c.methods.push(method("__getattr__", vec![param("self", None, span), param("name", None, span)], None, vec![stmt(StmtKind::Return(Some(get)), span)], span));
}

fn uses(b: &Block) -> bool {
    b.iter().any(|s| ["vars", "dir", "getattr", "setattr", "hasattr"].iter().any(|n| scan::mentions_name(s, n)) || mentions_dict(s))
}

fn mentions_dict(s: &Stmt) -> bool {
    fn within(e: &Expr) -> bool {
        let mut found = matches!(&e.kind, ExprKind::Attr { name, .. } if &*name.name == "__dict__");
        scan::each_child(e, &mut |c| found |= within(c));
        found
    }
    scan::stmt_exprs(s).into_iter().any(within) || scan::child_blocks(s).into_iter().any(|b| b.iter().any(mentions_dict))
}

/// `setattr(self, name, value)` with a name that is no text in the program.
fn sets_own(b: &Block) -> bool {
    b.iter().any(|s| {
        let here = match &s.kind {
            StmtKind::Expr(Expr { kind: ExprKind::Call { callee, args }, .. }) => {
                is(callee, "setattr") && args.len() == 3 && is(&args[0].value, "self") && !matches!(args[1].value.kind, ExprKind::Str(_))
            }
            _ => false,
        };
        here || scan::child_blocks(s).into_iter().any(sets_own)
    })
}

fn is(e: &Expr, n: &str) -> bool {
    matches!(&e.kind, ExprKind::Name(x) if &**x == n)
}

/// `x` of `vars(x)` and `x.__dict__`
fn owner(e: &Expr) -> Option<&Expr> {
    match &e.kind {
        ExprKind::Attr { obj, name, optional: false } if &*name.name == "__dict__" => Some(obj),
        ExprKind::Call { callee, args } if is(callee, "vars") => match &args[..] {
            [Arg { name: None, value }] => Some(value),
            _ => None,
        },
        _ => None,
    }
}

struct Pass<'d> {
    uses: bool,
    /// `setattr` for an object other than `self`
    outside: bool,
    diags: &'d mut Vec<Diag>,
}

impl Pass<'_> {
    fn block(&mut self, b: &mut Block) {
        for s in b {
            match &mut s.kind {
                // Methods are visited by `module`.
                StmtKind::Class(_) => continue,
                StmtKind::Func(f) => {
                    if uses(&f.body) {
                        self.block(&mut Rc::make_mut(f).body);
                    }
                }
                _ => {}
            }
            self.stmt(s);
            exprs_mut(s, &mut |e| self.expr(e));
            blocks_mut(s, &mut |b| self.block(b));
        }
    }

    fn stmt(&mut self, s: &mut Stmt) {
        let span = s.span;
        let new = match &s.kind {
            StmtKind::Expr(Expr { kind: ExprKind::Call { callee, args }, .. }) => {
                let ExprKind::Attr { obj, name: m, .. } = &callee.kind else { return };
                let Some(of) = owner(obj) else { return };
                match &*m.name {
                    "update" => set_all(of, Expr { kind: ExprKind::Call { callee: Box::new(name("dict", span)), args: args.clone() }, span }, span),
                    "clear" | "pop" | "popitem" | "setdefault" => {
                        self.refuse(m.span);
                        return;
                    }
                    _ => return,
                }
            }
            StmtKind::Assign { targets, value } => {
                let [target] = &targets[..] else { return };
                match &target.kind {
                    ExprKind::Index { obj, index } => {
                        let Some(of) = owner(obj) else { return };
                        match &index.kind {
                            // See `attr_hooks::own_dicts`.
                            ExprKind::Str(_) if is(of, "self") => return,
                            ExprKind::Str(n) => {
                                let target = Expr { kind: ExprKind::Attr { obj: Box::new(of.clone()), name: ident(n.clone(), index.span), optional: false }, span: target.span };
                                StmtKind::Assign { targets: vec![target], value: value.clone() }
                            }
                            _ => StmtKind::Expr(set(of.clone(), (**index).clone(), value.clone(), span)),
                        }
                    }
                    _ => match owner(target) {
                        Some(of) => set_all(of, value.clone(), span),
                        None => return,
                    },
                }
            }
            _ => return,
        };
        s.kind = new;
    }

    fn refuse(&mut self, at: Span) {
        self.diags.push(
            Diag::error(at, "an object keeps the attributes that its class has", "objek selalu punya atribut yang dimiliki kelasnya").help(
                "keep the values in a dict of its own: `self.values = {}`",
                "simpan nilainya di dict tersendiri: `self.nilai = {}`",
            ),
        );
    }

    fn expr(&mut self, e: &mut Expr) {
        let span = e.span;
        if let ExprKind::Index { obj, index } = &e.kind {
            if let (ExprKind::Attr { .. }, ExprKind::Str(n), Some(of)) = (&obj.kind, &index.kind, owner(obj)) {
                if !is(of, "self") {
                    e.kind = ExprKind::Attr { obj: Box::new(of.clone()), name: ident(n.clone(), index.span), optional: false };
                }
                return;
            }
        }
        let dict = match &e.kind {
            ExprKind::Attr { obj, .. } if owner(e).is_some() => Some((**obj).clone()),
            _ => None,
        };
        if let Some(of) = dict {
            *e = call(name(DICT, span), vec![of], span);
            self.uses = true;
        }
        if let ExprKind::Call { callee, args } = &e.kind {
            let text = |i: usize| args.get(i).is_some_and(|a| matches!(&a.value.kind, ExprKind::Str(n) if &**n != "__dict__"));
            let reads = is(callee, "vars") || is(callee, "dir");
            if reads && args.len() == 1 || ["getattr", "hasattr", "setattr"].iter().any(|n| is(callee, n)) && !text(1) {
                self.uses = true;
                self.outside |= is(callee, "setattr") && args.first().is_some_and(|a| !is(&a.value, "self"));
            }
        }
        parts_mut(e, &mut |x| self.expr(x));
    }
}

fn set(of: Expr, key: Expr, value: Expr, span: Span) -> Expr {
    call(name("setattr", span), vec![of, key, value], span)
}

/// `for k, v in values.items(): setattr(x, k, v)`
fn set_all(of: &Expr, values: Expr, span: Span) -> StmtKind {
    const K: &str = "@key";
    const V: &str = "@value";
    let items = Expr { kind: ExprKind::Attr { obj: Box::new(values), name: ident("items", span), optional: false }, span };
    let one = stmt(StmtKind::Expr(set(of.clone(), name(K, span), name(V, span), span)), span);
    let target = Expr { kind: ExprKind::Tuple(vec![name(K, span), name(V, span)]), span };
    StmtKind::For { target, iter: call(items, vec![], span), body: vec![one], orelse: None }
}
