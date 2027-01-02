//! Methods with `yield` whose name stands for a method that returns a list in a related class:
//!
//! ```text
//! class Source:                            class Live(Source):
//!     def rows(self): return [1, 2]            def rows(self): return self.rows~Live()
//! class Live(Source):                          def rows~Live(self):
//!     def rows(self):                 =>           yield 3
//!         yield 3
//! ```
//!
//! A function with `yield` always gives a generator. One that returns a generator can also return it as a value of any
//! kind, which is what `source.rows()` gives for both classes.

use crate::decorate::{attr, call, ident, name, stmt};
use crate::modules::Loaded;
use crate::scan::{returns_value, yields};
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;

use wear_syntax::name::Name;

pub fn run(l: &mut Loaded) {
    let families = Families::new(l);
    let mut lists: HashSet<(Name, Name)> = HashSet::default();
    let mut generators = false;
    each_method(l, &mut |class, f| {
        if yields(&f.body) {
            generators |= is_plain(f);
        } else if returns_value(&f.body) && !is_iter(f) {
            lists.insert((families.of(class), f.name.name.clone()));
        }
    });
    if !generators || lists.is_empty() {
        return;
    }
    for c in l.mods.iter_mut().filter(|m| !m.is_std).flat_map(|m| &mut m.ast.body) {
        let StmtKind::Class(c) = &mut c.kind else { continue };
        let family = families.of(&c.name.name);
        let split = |f: &Rc<FuncDef>| is_plain(f) && yields(&f.body) && lists.contains(&(family.clone(), f.name.name.clone()));
        if !c.methods.iter().any(split) {
            continue;
        }
        let c = Rc::make_mut(c);
        let class = c.name.name.clone();
        let steps: Vec<_> = c.methods.iter_mut().filter(|f| split(f)).map(|f| apart(Rc::make_mut(f), &class)).collect();
        c.methods.extend(steps);
    }
}

fn each_method<'a>(l: &'a Loaded, see: &mut dyn FnMut(&'a Name, &'a FuncDef)) {
    for s in l.mods.iter().filter(|m| !m.is_std).flat_map(|m| &m.ast.body) {
        if let StmtKind::Class(c) = &s.kind {
            c.methods.iter().for_each(|f| see(&c.name.name, f));
        }
    }
}

/// An ordinary method, called with an object. `__iter__` has to give an iterator in every class.
fn is_plain(f: &FuncDef) -> bool {
    let simple = |p: &Param| !p.star && !p.rest && !p.named;
    f.decorators.is_empty() && f.cls.is_none() && !f.is_async && !f.name.name.starts_with("__") && !f.params.is_empty() && f.params.iter().all(simple)
}

/// `-> iter[int]`, which `Iterator[int]` has become: the annotation counts, whatever other classes return.
fn is_iter(f: &FuncDef) -> bool {
    f.ret.as_ref().is_some_and(|r| matches!(&r.kind, TypeExprKind::Name { path, .. } if path.len() == 1 && &*path[0].name == "iter"))
}

/// Leaves a method that only calls the generator, and returns the generator.
fn apart(f: &mut FuncDef, class: &str) -> Rc<FuncDef> {
    let span = f.name.span;
    let mut steps = f.clone();
    // No program can have such a name, and a subclass with a method of the same name does not replace it.
    steps.name = ident(format!("{}~{class}", f.name.name), span);
    steps.doc = None;
    steps.params.iter_mut().for_each(|p| p.default = None);
    let args = f.params[1..].iter().map(|p| name(&p.name.name, span)).collect();
    let made = call(attr(&f.params[0].name.name, &steps.name, span), args, span);
    f.body = vec![stmt(StmtKind::Return(Some(made)), span)].into();
    f.ret = None;
    Rc::new(steps)
}

/// Classes that are connected by their base classes, by name.
struct Families(HashMap<Name, Name>);

impl Families {
    fn new(l: &Loaded) -> Self {
        let mut all = Families(HashMap::default());
        for s in l.mods.iter().filter(|m| !m.is_std).flat_map(|m| &m.ast.body) {
            let StmtKind::Class(c) = &s.kind else { continue };
            for b in c.bases() {
                let TypeExprKind::Name { path, .. } = &b.kind else { continue };
                let Some(base) = path.last() else { continue };
                let (a, b) = (all.of(&c.name.name), all.of(&base.name));
                if a != b {
                    all.0.insert(a, b);
                }
            }
        }
        all
    }

    /// The class that stands for the whole family.
    fn of(&self, class: &Name) -> Name {
        let mut at = class;
        while let Some(next) = self.0.get(at) {
            at = next;
        }
        at.clone()
    }
}
