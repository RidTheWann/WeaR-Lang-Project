//! What stands in the body of a class and means more than a field with a default.
//!
//! `__repr__ = lambda self: f"B({self.v})"` is a method. `size = limit * 2` and `id = next(ids)` are computed once, where
//! the class is defined, and every object starts with that value:
//!
//! ```text
//! class D:                      class D:
//!     size = limit * 2     =>       const size@once = limit * 2
//!                                   size = D.size@once
//! ```
//!
//! Values that are the same at any time, such as `0` or `math.pi`, stay where they are.

use crate::decorate::{attr, ident, stmt};
use crate::scan::{self, each_child, Name};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;

/// Ends the name of the constant that keeps such a value; no name of a program contains it.
pub const ONCE: &str = "@once";

/// Functions of Python that always give the same for the same arguments.
const CONVERSIONS: &[&str] = &["float", "int", "str", "bool", "len", "abs", "min", "max", "round", "ord", "chr", "sum", "pow", "tuple", "range", "frozenset"];

// ------------------------------------------------------------- lambdas

/// `area = lambda self: self.w * self.h` in the body of a class becomes a method.
pub fn lambda_methods(b: &mut Block) {
    for s in b {
        let StmtKind::Class(c) = &mut s.kind else { continue };
        if !c.fields.iter().any(|f| as_method(f).is_some()) {
            continue;
        }
        let c = Rc::make_mut(c);
        for f in std::mem::take(&mut c.fields) {
            match as_method(&f) {
                Some(m) => c.methods.push(Rc::new(m)),
                None => c.fields.push(f),
            }
        }
    }
}

fn as_method(f: &FieldDef) -> Option<FuncDef> {
    let Some(Expr { kind: ExprKind::Lambda { params, body }, span }) = &f.default else { return None };
    let special = f.name.name.starts_with("__") && f.name.name.ends_with("__");
    let first = &params.first()?.name.name;
    if f.ty.is_some() || !(special || &**first == "self") || params[0].star || params[0].rest {
        return None;
    }
    let mut body = match body {
        LambdaBody::Expr(e) => vec![stmt(StmtKind::Return(Some((**e).clone())), e.span)],
        LambdaBody::Block(b) => (**b).clone(),
    };
    let mut params = params.clone();
    if &**first != "self" {
        // `lambda a, b: a.x < b.x`
        crate::decorate::rewrite(&mut body, &mut |e| {
            if matches!(&e.kind, ExprKind::Name(n) if n == first) {
                e.kind = ExprKind::Name("self".into());
            }
        });
        params[0].name.name = "self".into();
    }
    Some(FuncDef {
        name: f.name.clone(),
        generics: vec![],
        params,
        ret: None,
        body,
        export: false,
        decorators: vec![],
        cls: None,
        is_async: false,
        doc: None,
        span: *span,
    })
}

// ------------------------------------------------------ values made once

/// Gives every value that could change a constant of the class.
pub fn once(b: &mut Block) {
    if !b.iter().any(|s| matches!(&s.kind, StmtKind::Class(c) if c.fields.iter().any(|f| f.default.is_some()))) {
        return;
    }
    let known = Known::collect(b);
    let mut enums: HashSet<Name> = HashSet::new();
    // Names that the program defines further down: `right = Right()` above `class Right` cannot be made yet.
    let mut below: Vec<Name> = b.iter().rev().filter_map(defined).collect();
    // Classes with such a value: their objects cannot be made yet either.
    let mut waiting: Vec<Name> = vec![];
    for s in b {
        let own_name = defined(s);
        let before = |e: &Expr| !below.iter().chain(&waiting).any(|n| scan::mentions(e, n) && (own_name.as_ref() != Some(n) || !only_attrs(e, n)));
        let StmtKind::Class(c) = &mut s.kind else {
            below.truncate(below.len() - usize::from(own_name.is_some()));
            continue;
        };
        let last = |t: &TypeExpr| if let TypeExprKind::Name { path, .. } = &t.kind { path.last().map(|n| n.name.clone()) } else { None };
        let own = |f: &FieldDef| f.ty.as_ref().is_none_or(|t| !names_any(t, &c.generics) && !is_class_var(t));
        let part = |f: &FieldDef| f.default.as_ref().and_then(|e| known.part(e)).map(|(e, _)| before(e));
        let waits = c.fields.iter().any(|f| part(f) == Some(false));
        let mut found: Vec<usize> = (0..c.fields.len()).filter(|i| own(&c.fields[*i]) && part(&c.fields[*i]) == Some(true)).collect();
        below.pop();
        if waits {
            waiting.extend(own_name);
        }
        if c.bases().filter_map(last).any(|n| n.ends_with("Enum") || n.ends_with("Flag") || enums.contains(&n)) {
            enums.insert(c.name.name.clone());
            found.clear();
        }
        if found.is_empty() {
            continue;
        }
        let c = Rc::make_mut(c);
        for i in found {
            let f = &mut c.fields[i];
            let Some((value, is_factory)) = f.default.as_mut().and_then(|e| known.part_mut(e)) else { continue };
            let at = value.span;
            let kept = ident(format!("{}{ONCE}", f.name.name), at);
            let value = std::mem::replace(value, attr(&c.name.name, &kept, at));
            let ty = f.ty.clone().filter(|t| !is_factory && !crate::decorate::is_any(t));
            c.consts.push((kept, ty, value));
        }
    }
}

/// The function or class that a statement defines.
fn defined(s: &Stmt) -> Option<Name> {
    match &s.kind {
        StmtKind::Func(f) => Some(f.name.name.clone()),
        StmtKind::Class(c) => Some(c.name.name.clone()),
        StmtKind::Enum(e) => Some(e.name.name.clone()),
        _ => None,
    }
}

/// `items = []` without a type: the class keeps the list, and objects begin with it.
pub fn keep(c: &mut ClassDef, field: usize) {
    let (class, f) = (c.name.name.clone(), &mut c.fields[field]);
    let Some(value) = f.default.take() else { return };
    let kept = ident(format!("{}{ONCE}", f.name.name), value.span);
    f.default = Some(attr(&class, &kept, value.span));
    c.consts.push((kept, None, value));
}

fn is_class_var(t: &TypeExpr) -> bool {
    matches!(&t.kind, TypeExprKind::Name { path, .. } if path.last().is_some_and(|n| &*n.name == "ClassVar"))
}

/// The type contains one of these names.
fn names_any(t: &TypeExpr, names: &[Ident]) -> bool {
    match &t.kind {
        TypeExprKind::Name { path, args } => names.iter().any(|n| path.len() == 1 && n.name == path[0].name) || args.iter().any(|a| names_any(a, names)),
        TypeExprKind::Optional(t) | TypeExprKind::Weak(t) => names_any(t, names),
        TypeExprKind::Tuple(ts) => ts.iter().any(|t| names_any(t, names)),
        TypeExprKind::Func { params, ret } => params.iter().any(|t| names_any(t, names)) || ret.as_ref().is_some_and(|t| names_any(t, names)),
    }
}

/// Every use of `class` is `class.name`: an attribute that has its value already.
fn only_attrs(e: &Expr, class: &str) -> bool {
    match &e.kind {
        ExprKind::Attr { obj, .. } if matches!(&obj.kind, ExprKind::Name(n) if &**n == class) => true,
        ExprKind::Name(n) => &**n != class,
        ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Attr { obj, .. } if matches!(&obj.kind, ExprKind::Name(n) if &**n == class)) => false,
        _ => {
            let mut all = true;
            each_child(e, &mut |x| all &= only_attrs(x, class));
            all
        }
    }
}

/// What the module says about names whose value changes.
#[derive(Default)]
struct Known {
    /// Variables of the module that get a value more than once.
    changing: HashSet<Name>,
    /// `x.size = 3`: names of attributes that are assigned somewhere.
    attrs: HashSet<Name>,
    /// Value types of the program: `Vec2(0, 0)`.
    structs: HashSet<Name>,
}

impl Known {
    fn collect(b: &Block) -> Self {
        let mut k = Known::default();
        let mut counts = HashMap::new();
        k.block(b, false, true, &mut counts);
        let mut globals = vec![];
        scan::declared_globals(b, &mut globals);
        k.changing.extend(counts.into_iter().filter(|(_, n)| *n > 1).map(|(n, _)| n));
        k.changing.extend(globals.into_iter().map(|g| g.name));
        for s in b {
            if let StmtKind::Class(c) = &s.kind {
                if c.is_struct {
                    k.structs.insert(c.name.name.clone());
                }
            }
        }
        k
    }

    fn block(&mut self, b: &Block, in_loop: bool, outside: bool, counts: &mut HashMap<Name, u32>) {
        for s in b {
            let (targets, more): (Vec<&Expr>, u32) = match &s.kind {
                StmtKind::Assign { targets, .. } => (targets.iter().collect(), 1),
                StmtKind::AugAssign { target, .. } => (vec![target], 2),
                StmtKind::Decl { target, value: Some(_), .. } => (vec![target], 1),
                StmtKind::For { target, .. } => (vec![target], 2),
                StmtKind::Func(f) => {
                    self.block(&f.body, false, false, counts);
                    continue;
                }
                StmtKind::Class(c) => {
                    c.methods.iter().for_each(|m| self.block(&m.body, false, false, counts));
                    continue;
                }
                _ => (vec![], 0),
            };
            for t in targets {
                self.target(t);
                let mut names = vec![];
                scan::target_names(t, &mut names);
                if outside {
                    names.into_iter().for_each(|(n, _)| *counts.entry(n).or_default() += more + u32::from(in_loop));
                }
            }
            let in_loop = in_loop || matches!(s.kind, StmtKind::For { .. } | StmtKind::While { .. });
            scan::child_blocks(s).into_iter().for_each(|b| self.block(b, in_loop, outside, counts));
        }
    }

    fn target(&mut self, t: &Expr) {
        match &t.kind {
            ExprKind::Attr { name, .. } => _ = self.attrs.insert(name.name.clone()),
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| self.target(t)),
            ExprKind::Star(t) => self.target(t),
            _ => {}
        }
    }

    /// Evaluating it later, or again, gives the same.
    fn is_fixed(&self, e: &Expr) -> bool {
        let inside = |e: &Expr| {
            let mut all = true;
            each_child(e, &mut |x| all &= self.is_fixed(x));
            all
        };
        match &e.kind {
            ExprKind::Name(n) => !self.changing.contains(n),
            ExprKind::Attr { obj, name, .. } => self.is_fixed(obj) && !self.attrs.contains(&name.name),
            ExprKind::Lambda { .. } => true,
            ExprKind::Call { callee, .. } => {
                matches!(&callee.kind, ExprKind::Name(n) if CONVERSIONS.contains(&&**n) || self.structs.contains(n)) && inside(e)
            }
            ExprKind::Index { .. } | ExprKind::Slice { .. } | ExprKind::Walrus { .. } | ExprKind::Await(_) | ExprKind::GenExp { .. } => false,
            _ => inside(e),
        }
    }

    /// The part of a default that belongs to the definition of the class: all of it, or the value in
    /// `field(default=f())` and the function in `field(default_factory=count(1).__next__)`. True: it is such a function.
    fn part<'e>(&self, e: &'e Expr) -> Option<(&'e Expr, bool)> {
        if let Some((i, is_factory)) = self.in_field(e) {
            let ExprKind::Call { args, .. } = &e.kind else { return None };
            return Some((&args[i].value, is_factory));
        }
        (!is_field_call(e) && !crate::class_attrs::is_place(e) && !self.is_fixed(e)).then_some((e, false))
    }

    fn part_mut<'e>(&self, e: &'e mut Expr) -> Option<(&'e mut Expr, bool)> {
        if let Some((i, is_factory)) = self.in_field(e) {
            let ExprKind::Call { args, .. } = &mut e.kind else { return None };
            return Some((&mut args[i].value, is_factory));
        }
        self.part(e).is_some().then_some((e, false))
    }

    fn in_field(&self, e: &Expr) -> Option<(usize, bool)> {
        let ExprKind::Call { args, .. } = &e.kind else { return None };
        if !is_field_call(e) {
            return None;
        }
        let named = |a: &Arg, n: &str| a.name.as_ref().is_some_and(|x| &*x.name == n);
        let i = args.iter().position(|a| (named(a, "default") || named(a, "default_factory")) && !crate::class_attrs::is_place(&a.value) && !self.is_fixed(&a.value))?;
        Some((i, named(&args[i], "default_factory")))
    }
}

/// `field(...)` of `dataclasses`
fn is_field_call(e: &Expr) -> bool {
    let ExprKind::Call { callee, args } = &e.kind else { return false };
    let is_field = match &callee.kind {
        ExprKind::Name(n) => &**n == "field",
        ExprKind::Attr { obj, name, .. } => &*name.name == "field" && matches!(obj.kind, ExprKind::Name(_)),
        _ => false,
    };
    is_field && args.iter().all(|a| a.name.is_some())
}
