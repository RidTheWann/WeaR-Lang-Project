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

use crate::class_attrs::{base_names, ClassAttrs};
use crate::decorate::{blocks_mut, call, ident, name, param, stmt};
use crate::modules::Loaded;
use crate::scan::{self, Name};
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::marks::{Mark, Marks};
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
    // All of this is about code that gives a value to an attribute of something else than `self`.
    let sets_any = l.mods.iter().any(|m| !m.is_std && Marks::of(&m.ast.body).has(Mark::ATTR_SET));
    if !sets_any && l.class_sets.is_empty() {
        return;
    }
    let attrs = new_attrs(l).unwrap_or_else(|| ClassAttrs::collect(l));
    if !attrs.has_any() {
        return;
    }
    let sets = l.class_sets.clone();
    let mut setters = Setters { attrs: &attrs, sets: &sets, made: vec![] };
    for m in l.mods.iter_mut().filter(|m| !m.is_std) {
        setters.block(&mut m.ast.body);
    }
    let made = setters.made;
    if made.is_empty() {
        followers(l, attrs);
    } else {
        let mut by_attr: HashMap<Name, Vec<usize>> = HashMap::default();
        for (i, (attr, _)) in made.iter().enumerate() {
            by_attr.entry(*attr).or_default().push(i);
        }
        for s in l.mods.iter_mut().filter(|m| !m.is_std).flat_map(|m| &mut m.ast.body) {
            let StmtKind::Class(c) = &mut s.kind else { continue };
            let class = c.name.name;
            let firsts = attrs.declared_by(&class).iter().filter(|a| by_attr.contains_key(*a) && attrs.is_first(&class, a));
            let mut own: Vec<usize> = firsts.flat_map(|a| &by_attr[a]).copied().collect();
            own.sort_unstable();
            own.dedup();
            if !own.is_empty() {
                Rc::make_mut(c).methods.extend(own.into_iter().map(|i| made[i].1.clone()));
            }
        }
        followers(l, ClassAttrs::collect(l));
    }
}

/// The class gets an attribute that its body does not have: it is none before. Gives back what is known about the
/// attributes if nothing has changed.
fn new_attrs(l: &mut Loaded) -> Option<ClassAttrs> {
    let attrs = ClassAttrs::collect(l);
    let mut new = attrs.undeclared();
    // `hasattr(cls, "_one")` asks for the value from now on. Another class may not have the attribute at all.
    let mut questions: HashMap<Name, Vec<(Option<Name>, Span)>> = HashMap::default();
    for (a, class, at) in &attrs.asked {
        questions.entry(*a).or_default().push((*class, *at));
    }
    let asked = |a: &Name| questions.get(a).map_or(&[][..], |q| q);
    new.retain(|(c, a)| !attrs.asks_any && asked(a).iter().all(|x| x.0.as_ref().is_some_and(|k| attrs.inherits(k, c))));
    let tests: HashSet<Span> = new.iter().flat_map(|(_, a)| asked(a).iter().map(|x| x.1)).collect();
    for v in l.class_sets.values().filter(|v| !attrs.asks_any && asked(&v[0]).is_empty()) {
        new.extend(v[1..].iter().map(|c| (c.clone(), v[0].clone())));
    }
    if new.is_empty() {
        return Some(attrs);
    }
    new.sort();
    new.dedup();
    let names: HashSet<Name> = new.iter().map(|x| x.1).collect();
    let mut methods: HashSet<(Name, Name)> = HashSet::default();
    for s in l.mods.iter().filter(|m| !m.is_std).flat_map(|m| &m.ast.body) {
        if let StmtKind::Class(c) = &s.kind {
            methods.extend(c.methods.iter().map(|m| (c.name.name, m.name.name)).filter(|m| names.contains(&m.1)));
        }
    }
    new.retain(|(c, a)| methods.is_empty() || !attrs.related(*c).iter().any(|d| methods.contains(&(*d, *a))));
    let mut of_class: HashMap<Name, Vec<Name>> = HashMap::default();
    for (c, a) in new {
        of_class.entry(c).or_default().push(a);
    }
    for s in l.mods.iter_mut().filter(|m| !m.is_std).flat_map(|m| &mut m.ast.body) {
        let StmtKind::Class(c) = &mut s.kind else { continue };
        for (i, n) in of_class.get(&c.name.name).into_iter().flatten().enumerate() {
            let at = Span { hi: c.name.span.hi + 1 + i as u32, ..c.name.span };
            let none = Expr { kind: ExprKind::None, span: at };
            let c = Rc::make_mut(c);
            // `key: str` without a value
            match c.fields.iter_mut().find(|f| f.name.name == *n) {
                Some(f) => (f.ty, f.default) = (None, Some(none)),
                None => c.fields.push(FieldDef { name: ident(n.clone(), at), ty: None, default: Some(none) }),
            }
        }
    }
    if tests.is_empty() {
        return None;
    }
    let mut ask = |e: &mut Expr| {
        let ExprKind::Call { args, .. } = &e.kind else { return };
        let [x, Arg { value: Expr { kind: ExprKind::Str(n), .. }, .. }] = &args[..] else { return };
        if tests.contains(&e.span) {
            let value = Expr { kind: ExprKind::Attr { obj: Box::new(x.value.clone()), name: ident(&**n, e.span), optional: false }, span: e.span };
            e.kind = ExprKind::Compare(Box::new(value), vec![(CmpOp::IsNot, Expr { kind: ExprKind::None, span: e.span })]);
        }
    };
    for m in l.mods.iter_mut().filter(|m| !m.is_std) {
        crate::decorate::rewrite_all(&mut m.ast.body, &mut ask);
    }
    None
}

/// Classes whose variable is the one of the class above until it is set.
fn followers(l: &mut Loaded, mut attrs: ClassAttrs) {
    let assigned = attrs.assigned_names();
    if assigned.is_empty() {
        return;
    }
    for s in l.mods.iter_mut().filter(|m| !m.is_std).flat_map(|m| &mut m.ast.body) {
        let StmtKind::Class(c) = &mut s.kind else { continue };
        let above: Vec<Name> = base_names(c).flat_map(|b| attrs.above(b)).collect();
        let mut names: Vec<Name> = above.iter().flat_map(|c| attrs.declared_by(c)).filter(|a| assigned.contains(*a)).copied().collect();
        names.sort();
        names.dedup();
        let found: Vec<(Name, TypeExpr)> = names.iter().filter_map(|n| Some((*n, attrs.follows(c, n)?))).collect();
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
    sets: &'t crate::ClassSets,
    made: Vec<(Name, Rc<FuncDef>)>,
}

impl Setters<'_> {
    fn block(&mut self, b: &mut Block) {
        for s in b {
            self.stmt(s);
            match &mut s.kind {
                StmtKind::Func(f) if self.holds(&f.body) => self.block(&mut Rc::make_mut(f).body),
                StmtKind::Class(c) if c.methods.iter().any(|m| self.holds(&m.body)) => {
                    for m in &mut Rc::make_mut(c).methods {
                        if self.holds(&m.body) {
                            self.block(&mut Rc::make_mut(m).body);
                        }
                    }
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
        let of_value = || match &target.kind {
            ExprKind::Attr { obj, name, .. } if self.sets.contains_key(&target.span) => Some((&**obj, name)),
            _ => None,
        };
        let Some((x, attr)) = of_type(target).or_else(of_value).map(|(x, n)| (x.clone(), n.clone())) else { return };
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
            body: body.into(),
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

impl Setters<'_> {
    /// The block assigns something like `type(x).count`.
    fn holds(&self, b: &Block) -> bool {
        let is_one = |t: &Expr| of_type(t).is_some() || self.sets.contains_key(&t.span);
        b.iter().any(|s| {
            let found = match &s.kind {
                StmtKind::Assign { targets, .. } => targets.iter().any(is_one),
                StmtKind::AugAssign { target, .. } => is_one(target),
                StmtKind::Func(f) => self.holds(&f.body),
                _ => false,
            };
            found || scan::child_blocks(s).any(|b| self.holds(b))
        })
    }
}
