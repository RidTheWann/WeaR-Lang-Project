//! An attribute in one class and a property of the same name in a related one:
//!
//! ```text
//! class Animal:                          class Animal:
//!     sound = "..."                          sound@own = "..."
//! class Snake(Animal):             =>        @property
//!     @property                              def sound(self): return self.sound@own
//!     def sound(self): return "sss"          @sound.setter
//!                                            def sound(self, value): self.sound@own = value
//! ```
//!
//! So every class of the family has the property, and the class of the object decides which one runs. The other
//! direction, `sound = "woof"` below a class with the property, is the same.

use crate::class_attrs::{is_class_var, ClassAttrs};
use crate::decorate::{attr, call, ident, method, name, param, stmt};
use crate::decls::has_mark;
use crate::modules::Loaded;
use crate::scan::{self, Name};
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// Behind the name of a field that a property stands for.
pub const OWN: &str = "@own";

/// The name of a field as the program writes it.
pub fn shown(field: &str) -> &str {
    field.strip_suffix(OWN).unwrap_or(field)
}

/// What the classes of the program say about one name.
#[derive(Default)]
struct Uses {
    /// Classes with the property; true: with a setter.
    properties: HashMap<Name, bool>,
    /// Classes with a value or a type for it in their body.
    fields: HashSet<Name>,
    /// Classes with `self.name = ...` in a method.
    assigned: HashSet<Name>,
}

pub fn run(l: &mut Loaded) {
    let mut uses: HashMap<Name, Uses> = HashMap::default();
    let classes = || l.mods.iter().filter(|m| !m.is_std).flat_map(|m| &m.ast.body).filter_map(|s| if let StmtKind::Class(c) = &s.kind { Some(c) } else { None });
    for m in classes().flat_map(|c| c.methods.iter().map(move |m| (c, m))) {
        if has_mark(m.1, "property") && m.1.decorators.iter().all(|d| !matches!(&*d.path(), "static")) {
            let class = m.0.name.name.clone();
            let set = m.0.methods.iter().any(|s| s.name.name == m.1.name.name && has_mark(s, "setter"));
            uses.entry(m.1.name.name.clone()).or_default().properties.insert(class, set);
        }
    }
    if uses.is_empty() {
        return;
    }
    for c in classes() {
        for f in c.fields.iter().filter(|f| !c.is_struct && !f.ty.as_ref().is_some_and(is_class_var)) {
            if let Some(u) = uses.get_mut(&f.name.name) {
                u.fields.insert(c.name.name.clone());
            }
        }
        let mut set = vec![];
        c.methods.iter().for_each(|m| scan::init_fields(&m.body, &mut set));
        for (n, ..) in set {
            if let Some(u) = uses.get_mut(&n) {
                u.assigned.insert(c.name.name.clone());
            }
        }
    }
    uses.retain(|_, u| !u.fields.is_empty() || !u.assigned.is_empty());
    if uses.is_empty() {
        return;
    }
    let attrs = ClassAttrs::collect(l);
    let mut names: Vec<Name> = uses.keys().cloned().collect();
    names.sort();
    let plans: Vec<(Name, Plan)> = names.into_iter().filter_map(|n| Some((n.clone(), plan(&attrs, &n, &uses[&n])?))).collect();
    for s in l.mods.iter_mut().filter(|m| !m.is_std).flat_map(|m| &mut m.ast.body) {
        let StmtKind::Class(c) = &mut s.kind else { continue };
        for (n, p) in &plans {
            if p.turned.contains(&c.name.name) {
                turn(Rc::make_mut(c), n);
            } else if p.read_only.contains(&c.name.name) {
                let at = c.name.span;
                let text = format!("property '{n}' of '{}' object has no setter", c.name.name);
                let error = call(name("AttributeError", at), vec![Expr { kind: ExprKind::Str(text.as_str().into()), span: at }], at);
                let raise = stmt(StmtKind::Raise(Some(error), None), at);
                Rc::make_mut(c).methods.push(accessor(n, "setter", vec![raise], None, at));
            }
        }
    }
}

struct Plan {
    /// Classes whose attribute becomes a property.
    turned: HashSet<Name>,
    /// Classes with a property that cannot be assigned, below one where it can.
    read_only: HashSet<Name>,
}

fn plan(attrs: &ClassAttrs, n: &Name, u: &Uses) -> Option<Plan> {
    let below = |a: &Name, b: &Name| a != b && attrs.inherits(a, b);
    let related = |a: &Name, b: &Name| below(a, b) || below(b, a);
    let own = |c: &Name| u.properties.contains_key(c);
    // `self.size = 3` below the property calls its setter.
    let plain = |c: &&Name| !own(c) && !u.properties.keys().any(|p| below(c, p)) && !u.fields.iter().any(|f| below(c, f));
    let mut fields: HashSet<Name> = u.fields.iter().filter(|c| !own(c)).cloned().collect();
    fields.extend(u.assigned.iter().filter(plain).cloned());
    // Of the classes that only assign it the topmost has the field.
    let top = |c: &Name| u.fields.contains(c) || !fields.iter().any(|f| below(c, f));
    let fields: HashSet<Name> = fields.iter().filter(|c| top(c)).cloned().collect();
    // Everything that has to do with one of the conflicts.
    let mut family: HashSet<Name> = fields.iter().filter(|c| u.properties.keys().any(|p| related(c, p))).cloned().collect();
    loop {
        let more: Vec<Name> = fields.iter().chain(u.properties.keys()).filter(|c| !family.contains(*c) && family.iter().any(|f| related(c, f))).cloned().collect();
        if more.is_empty() {
            break;
        }
        family.extend(more);
    }
    if family.is_empty() || family.iter().any(|c| attrs.is_set_through(c, n)) {
        return None;
    }
    let turned: HashSet<Name> = family.iter().filter(|c| fields.contains(*c)).cloned().collect();
    let can_set = |c: &Name| turned.contains(c) || u.properties.get(c) == Some(&true);
    let read_only = family.iter().filter(|c| !can_set(c) && family.iter().any(|a| below(c, a) && can_set(a))).cloned().collect();
    Some(Plan { turned, read_only })
}

/// The field `n` of the class becomes a property of `n@own`.
fn turn(c: &mut ClassDef, n: &Name) {
    let kept: Name = format!("{n}{OWN}").into();
    let (mut at, mut ty) = (c.name.span, None);
    for f in c.fields.iter_mut().filter(|f| f.name.name == *n) {
        f.name.name = kept.clone();
        (at, ty) = (f.name.span, f.ty.clone());
    }
    let place = attr("self", &ident(kept, at), at);
    let mut get = (*accessor(n, "property", vec![stmt(StmtKind::Return(Some(place.clone())), at)], None, at)).clone();
    get.ret = ty.clone();
    let set = vec![stmt(StmtKind::Assign { targets: vec![place], value: name("value", at) }, at)];
    c.methods.push(Rc::new(get));
    c.methods.push(accessor(n, "setter", set, ty, at));
}

fn accessor(n: &Name, mark: &str, body: Block, ty: Option<TypeExpr>, at: Span) -> Rc<FuncDef> {
    let mut params = vec![param("self", None, at)];
    if mark == "setter" {
        params.push(param("value", ty, at));
    }
    let mut f = (*method(n, params, None, body, at)).clone();
    f.decorators = vec![Decorator { expr: name(mark, at), span: at }];
    Rc::new(f)
}
