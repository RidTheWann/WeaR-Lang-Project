//! Variables of a class that subclasses get for themselves.
//!
//! ```text
//! class Animal:
//!     count = 0
//!     def __init__(self): type(self).count += 1
//! class Bird(Animal): pass
//! ```
//!
//! `Bird.count` is the variable of `Animal` until something is assigned to it through `Bird`. So `Bird` gets
//! `count = Animal.count` and `count@set = false`, and as long as nothing has set the one of `Bird`, every assignment
//! to `Animal.count` changes it too, see `check/class_vars.rs`.
//!
//! Which class `type(x)` is only the running program knows: `type(x).count = 1` becomes a call of a class method.

use crate::class_attrs::ClassAttrs;
use crate::decorate::{blocks_mut, call, ident, name, param, stmt};
use crate::modules::Loaded;
use crate::scan::{self, Name};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// Behind the name of a variable: an assignment has made it the own one of this class.
pub const SET: &str = "@set";

/// The `x` of `type(x).count` and `x.__class__.count`, and the name of the attribute.
pub fn of_type(e: &Expr) -> Option<(&Expr, &Ident)> {
    let ExprKind::Attr { obj, name, optional: false } = &e.kind else { return None };
    let x = match &obj.kind {
        ExprKind::Attr { obj, name, optional: false } if &*name.name == "__class__" => obj,
        ExprKind::Call { callee, args } => match (&callee.kind, &args[..]) {
            (ExprKind::Name(f), [Arg { name: None, value }]) if &**f == "type" => value,
            _ => return None,
        },
        _ => return None,
    };
    Some((x, name))
}

pub fn run(l: &mut Loaded) {
    let attrs = ClassAttrs::collect(l);
    if !attrs.has_any() {
        return;
    }
    let mut setters = Setters { attrs: &attrs, made: vec![] };
    for m in l.mods.iter_mut().filter(|m| !m.is_std) {
        setters.block(&mut m.ast.body);
    }
    let made = setters.made;
    if !made.is_empty() {
        for s in l.mods.iter_mut().filter(|m| !m.is_std).flat_map(|m| &mut m.ast.body) {
            let StmtKind::Class(c) = &mut s.kind else { continue };
            let own = made.iter().filter(|(attr, _)| attrs.is_first(&c.name.name, attr)).map(|m| m.1.clone());
            let own: Vec<Rc<FuncDef>> = own.collect();
            if !own.is_empty() {
                Rc::make_mut(c).methods.extend(own);
            }
        }
    }
    followers(l);
}

/// Classes whose variable is the one of the class above until it is set.
fn followers(l: &mut Loaded) {
    let mut attrs = ClassAttrs::collect(l);
    let mut names: Vec<Name> = attrs.assigned_names().into_iter().collect();
    names.sort();
    if names.is_empty() {
        return;
    }
    for s in l.mods.iter_mut().filter(|m| !m.is_std).flat_map(|m| &mut m.ast.body) {
        let StmtKind::Class(c) = &mut s.kind else { continue };
        let found: Vec<(Name, TypeExpr)> = names.iter().filter_map(|n| Some((n.clone(), attrs.follows(c, n)?))).collect();
        for (i, (attr, base)) in found.into_iter().enumerate() {
            let TypeExprKind::Name { path, .. } = &base.kind else { continue };
            attrs.declare(&c.name.name, &attr);
            // Every variable needs a place of its own.
            let at = Span { hi: c.name.span.hi + 1 + i as u32, ..c.name.span };
            let mut above = name(&path[0].name, at);
            for p in path[1..].iter().map(|p| &p.name).chain([&attr]) {
                above = Expr { kind: ExprKind::Attr { obj: Box::new(above), name: ident(p.clone(), at), optional: false }, span: at };
            }
            let no = Expr { kind: ExprKind::Bool(false), span: at };
            let c = Rc::make_mut(c);
            c.fields.push(FieldDef { name: ident(attr.clone(), at), ty: None, default: Some(above) });
            c.fields.push(FieldDef { name: ident(format!("{attr}{SET}"), at), ty: None, default: Some(no) });
        }
    }
}

struct Setters<'t> {
    attrs: &'t ClassAttrs,
    made: Vec<(Name, Rc<FuncDef>)>,
}

impl Setters<'_> {
    fn block(&mut self, b: &mut Block) {
        for s in b {
            self.stmt(s);
            match &mut s.kind {
                StmtKind::Func(f) if holds(&f.body) => self.block(&mut Rc::make_mut(f).body),
                StmtKind::Class(c) if c.methods.iter().any(|m| holds(&m.body)) => {
                    Rc::make_mut(c).methods.iter_mut().filter(|m| holds(&m.body)).for_each(|m| self.block(&mut Rc::make_mut(m).body));
                }
                _ => {}
            }
            blocks_mut(s, &mut |b| self.block(b));
        }
    }

    /// `type(x).count += n` => `x.count@class(n)` with `def count@class(cls, value): cls.count += value`
    fn stmt(&mut self, s: &mut Stmt) {
        let (target, value) = match &mut s.kind {
            StmtKind::Assign { targets, value } if targets.len() == 1 => (&mut targets[0], value),
            StmtKind::AugAssign { target, value, .. } => (target, value),
            _ => return,
        };
        let Some((x, attr)) = of_type(target).map(|(x, n)| (x.clone(), n.clone())) else { return };
        if !self.attrs.is_declared(&attr.name) {
            return;
        }
        let at = s.span;
        let cls = Expr { kind: ExprKind::Attr { obj: Box::new(name("cls", attr.span)), name: attr.clone(), optional: false }, span: target.span };
        *target = cls;
        // `[]` gets its type from the variable.
        let mut args = vec![];
        if !scan::free_in_expr(value).is_empty() {
            args.push(std::mem::replace(value, name("value", value.span)));
        }
        let params = args.iter().map(|a| param("value", None, a.span)).collect();
        let setter: Name = format!("{}@class{}", attr.name, self.made.len()).into();
        let body = vec![s.clone()];
        let f = FuncDef {
            name: ident(setter.clone(), attr.span),
            generics: vec![],
            params,
            ret: None,
            body,
            export: false,
            decorators: vec![],
            cls: Some(ident("cls", attr.span)),
            is_async: false,
            doc: None,
            span: at,
        };
        self.made.push((attr.name.clone(), Rc::new(f)));
        let method = Expr { kind: ExprKind::Attr { obj: Box::new(x), name: ident(setter, attr.span), optional: false }, span: at };
        *s = stmt(StmtKind::Expr(call(method, args, at)), at);
    }
}

/// The block assigns something like `type(x).count`.
fn holds(b: &Block) -> bool {
    b.iter().any(|s| {
        let found = match &s.kind {
            StmtKind::Assign { targets, .. } => targets.iter().any(|t| of_type(t).is_some()),
            StmtKind::AugAssign { target, .. } => of_type(target).is_some(),
            StmtKind::Func(f) => holds(&f.body),
            _ => false,
        };
        found || scan::child_blocks(s).into_iter().any(holds)
    })
}
