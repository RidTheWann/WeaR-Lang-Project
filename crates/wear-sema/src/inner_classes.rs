//! Classes in the body of a class. The parser puts them in front of the class around them, under a name with both:
//!
//! ```text
//! class Stack:                                    class Stack._Node: ...
//!     class _Node: ...                            class Stack:
//!     top: _Node = None                  =>           top: Stack._Node = None
//!     def push(self, v):                              def push(self, v):
//!         self.top = Stack._Node(v, self.top)             self.top = Stack._Node(v, self.top)
//! ```
//!
//! Here every way to say it becomes that one name: `_Node` in the class body, `Stack._Node`, `self._Node`, `cls._Node`.
//! What another module says (`from stack import Stack`) is found by `Decls::inner_class`.

use crate::decls::Decls;
use crate::decorate::{blocks_mut, rewrite, rewrite_expr};
use crate::modules::Loaded;
use crate::scan::Name;
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::marks::Mark;
use wear_syntax::diag::Diag;

/// The last part of the name: `__name__` in Python.
pub fn last(name: &str) -> &str {
    let end = name.find('[').unwrap_or(name.len());
    name[..end].rfind('.').map_or(name, |i| &name[i + 1..])
}

/// The names of the classes around an inner one, the nearest first.
fn around(name: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(name.rsplit_once('.').map(|n| n.0), |n| n.rsplit_once('.').map(|n| n.0))
}

#[derive(Default)]
struct Classes {
    /// Inner classes, by their whole name.
    inner: HashSet<Name>,
    /// All classes with the names of their base classes.
    bases: HashMap<Name, Vec<Name>>,
}

/// `self._Node` in a method of the class with the name in front
pub type Use = (Name, Ident);

/// Gives back what the methods say through `self`, for classes of other modules, see [`replaced`].
pub fn module(body: &mut Block, diags: &mut Vec<Diag>) -> Vec<Use> {
    let mut classes = Classes::default();
    collect(body, &mut classes);
    if classes.inner.is_empty() {
        return vec![];
    }
    // `class B(A):`, where both stand in the body of one class
    let known = |bases: &HashMap<Name, Vec<Name>>, class: &str, n: &Name| {
        let inside = around(class).map(|o| Name::from(format!("{o}.{n}"))).find(|n| bases.contains_key(n));
        inside.unwrap_or_else(|| n.clone())
    };
    let full = classes.bases.iter().map(|(c, bs)| (c.clone(), bs.iter().map(|b| known(&classes.bases, c, b)).collect())).collect();
    classes.bases = full;
    let mut pass = Pass { c: &classes, diags, uses: vec![] };
    pass.block(body);
    pass.uses
}

/// `class Big(Order): class Line: ...` in another module than `Order`, whose methods say `self.Line`
pub fn replaced(d: &Decls, l: &Loaded, diags: &mut Vec<Diag>) {
    for (m, p) in l.mods.iter().enumerate() {
        for (class, name) in &p.inner_uses {
            let Some(t) = d.scopes[m].get(class).and_then(|e| e.ty) else { continue };
            if let Some(other) = d.replaces_inner(t, &name.name) {
                diags.push(unclear(name, class, &d.ty(other).name));
            }
        }
    }
}

/// The error of a `self._Node` that is another class for some objects.
pub fn unclear(name: &Ident, class: &str, other: &str) -> Diag {
    let short = &name.name;
    Diag::error(
        name.span,
        format!("`{short}` is a class in `{class}` and another one in `{other}`, so this one would be known only when the program runs"),
        format!("`{short}` adalah kelas di `{class}` dan kelas lain di `{other}`, jadi yang mana baru diketahui saat program berjalan"),
    )
    .help(
        format!("write `{class}.{short}`, or a method that makes the object and that `{other}` overrides"),
        format!("tulis `{class}.{short}`, atau metode yang membuat objeknya dan ditimpa oleh `{other}`"),
    )
}

fn collect(b: &mut Block, out: &mut Classes) {
    for s in b {
        let (name, bases) = match &mut s.kind {
            StmtKind::Class(c) => {
                let path = |t: &TypeExpr| match &t.kind {
                    TypeExprKind::Name { path, .. } => path.iter().map(|p| &*p.name).collect::<Vec<_>>().join("."),
                    _ => String::new(),
                };
                (c.name.name.clone(), c.bases().map(|b| path(b).into()).collect())
            }
            StmtKind::Enum(e) => (e.name.name.clone(), vec![]),
            StmtKind::Func(f) if has_class(&f.body) => {
                collect(&mut Rc::make_mut(f).body, out);
                continue;
            }
            _ => {
                blocks_mut(s, &mut |b| collect(b, out));
                continue;
            }
        };
        if let StmtKind::Class(c) = &mut s.kind {
            for i in 0..c.methods.len() {
                if has_class(&c.methods[i].body) {
                    collect(&mut Rc::make_mut(&mut Rc::make_mut(c).methods[i]).body, out);
                }
            }
        }
        if name.contains('.') {
            out.inner.insert(name.clone());
        }
        out.bases.insert(name, bases);
    }
}

/// Classes in functions inside do not count.
fn has_class(c: &Code) -> bool {
    fn has(s: &Stmt) -> bool {
        matches!(s.kind, StmtKind::Class(_) | StmtKind::Enum(_)) || crate::scan::child_blocks(s).flatten().any(has)
    }
    c.marks().own.has(Mark::TYPE) && c.iter().any(has)
}

impl Classes {
    /// The class `name` in the body of `class` or of one above it.
    fn find(&self, class: &str, name: &str) -> Option<Name> {
        let mut todo = vec![Name::from(class)];
        let mut seen = HashSet::default();
        while let Some(c) = todo.pop() {
            if let Some(n) = self.inner.get(&*format!("{c}.{name}")) {
                return Some(n.clone());
            }
            if seen.insert(c.clone()) {
                todo.extend(self.bases.get(&c).into_iter().flatten().rev().cloned());
            }
        }
        None
    }

    /// A class below `class` has another class of this name.
    fn replaced(&self, class: &Name, name: &str) -> Option<&Name> {
        let is_below = |c: &&Name| {
            let mut todo = vec![*c];
            let mut seen = HashSet::default();
            while let Some(c) = todo.pop() {
                if seen.insert(c) {
                    todo.extend(self.bases.get(c).into_iter().flatten());
                }
            }
            *c != class && seen.contains(class)
        };
        self.bases.keys().filter(|c| self.inner.contains(&*format!("{c}.{name}"))).find(is_below)
    }

    /// `Stack._Node` as an expression
    fn named(&self, e: &Expr) -> Option<Name> {
        match &e.kind {
            ExprKind::Name(n) if self.bases.contains_key(n) => Some(n.clone()),
            ExprKind::Attr { obj, name, optional: false } => self.find(&self.named(obj)?, &name.name),
            _ => None,
        }
    }

    /// `Stack._Node` in a type or a pattern; `class`: the one around it, where `_Node` is enough.
    fn path(&self, path: &mut Vec<Ident>, class: Option<&str>) {
        if let Some(c) = class.filter(|_| !self.bases.contains_key(&path[0].name)) {
            let scopes = std::iter::once(c).chain(around(c));
            if let Some(n) = scopes.filter_map(|c| self.inner.get(&*format!("{c}.{}", path[0].name))).next() {
                path[0].name = n.clone();
            }
        }
        while path.len() > 1 && self.bases.contains_key(&path[0].name) {
            let Some(n) = self.find(&path[0].name, &path[1].name) else { break };
            path[0].name = n;
            path.remove(1);
        }
    }

    fn pattern(&self, p: &mut Pattern, class: Option<&str>) {
        match &mut p.kind {
            PatternKind::Variant { path, args, value } => {
                let parts = path.len();
                self.path(path, class);
                if path.len() < parts {
                    // It is the class, and no value.
                    *value = None;
                }
                args.iter_mut().flatten().for_each(|p| self.pattern(p, class));
            }
            PatternKind::Tuple(ps) | PatternKind::List(ps) | PatternKind::Or(ps) => ps.iter_mut().for_each(|p| self.pattern(p, class)),
            PatternKind::Field(_, p) | PatternKind::As(p, _) => self.pattern(p, class),
            PatternKind::Dict(ps) => ps.iter_mut().for_each(|p| self.pattern(&mut p.1, class)),
            _ => {}
        }
    }

    /// Patterns and the types of `except`.
    fn others(&self, b: &mut Block, class: Option<&str>) {
        for s in b {
            match &mut s.kind {
                StmtKind::Match { arms, .. } => arms.iter_mut().flat_map(|a| &mut a.patterns).for_each(|p| self.pattern(p, class)),
                StmtKind::Try { handlers, .. } => handlers.iter_mut().flat_map(|h| &mut h.types).for_each(|t| {
                    if let TypeExprKind::Name { path, .. } = &mut t.kind {
                        self.path(path, class);
                    }
                }),
                StmtKind::Func(f) => self.others(&mut Rc::make_mut(f).body, class),
                _ => {}
            }
            blocks_mut(s, &mut |b| self.others(b, class));
        }
    }

    /// `_Node` in the class body itself, outside its methods.
    fn in_body(&self, e: &mut Expr, class: &str) {
        rewrite_expr(e, &mut |e| {
            if let ExprKind::Name(n) = &e.kind {
                if let Some(full) = self.inner.get(&*format!("{class}.{n}")) {
                    e.kind = ExprKind::Name(full.clone());
                }
            }
        });
    }
}

struct Pass<'a> {
    c: &'a Classes,
    diags: &'a mut Vec<Diag>,
    uses: Vec<Use>,
}

impl Pass<'_> {
    fn block(&mut self, b: &mut Block) {
        for s in b.iter_mut() {
            match &mut s.kind {
                StmtKind::Class(c) => self.class(Rc::make_mut(c)),
                StmtKind::Enum(e) => {
                    let e = Rc::make_mut(e);
                    let name = e.name.name.clone();
                    e.methods.iter_mut().for_each(|m| self.method(Rc::make_mut(m), &name));
                }
                StmtKind::Func(f) => self.block(&mut Rc::make_mut(f).body),
                _ => blocks_mut(s, &mut |b| self.block(b)),
            }
        }
        let c = self.c;
        rewrite(b, &mut |e| {
            if let Some(n) = matches!(e.kind, ExprKind::Attr { .. }).then(|| c.named(e)).flatten() {
                e.kind = ExprKind::Name(n);
            }
        });
        c.others(b, None);
        crate::unite::each_type(b, false, &mut |t| {
            if let TypeExprKind::Name { path, .. } = &mut t.kind {
                c.path(path, None);
            }
        });
    }

    fn class(&mut self, d: &mut ClassDef) {
        let (c, name) = (self.c, d.name.name.clone());
        for m in &mut d.methods {
            let m = Rc::make_mut(m);
            m.params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|e| c.in_body(e, &name));
            m.decorators.iter_mut().for_each(|e| c.in_body(&mut e.expr, &name));
            self.method(m, &name);
        }
        d.fields.iter_mut().filter_map(|f| f.default.as_mut()).for_each(|e| c.in_body(e, &name));
        d.consts.iter_mut().for_each(|x| c.in_body(&mut x.2, &name));
        if let Some(outer) = around(&name).next() {
            d.decorators.iter_mut().for_each(|e| c.in_body(&mut e.expr, outer));
            d.options.iter_mut().for_each(|a| c.in_body(&mut a.value, outer));
        }
        // All types of the class, also in its methods: `"_Node"` in quotes means the same.
        let mut all = vec![Stmt { span: d.span, kind: StmtKind::Class(Rc::new(d.clone())) }];
        crate::unite::each_type(&mut all, false, &mut |t| {
            if let TypeExprKind::Name { path, .. } = &mut t.kind {
                c.path(path, Some(&name));
            }
        });
        if let Some(StmtKind::Class(new)) = all.pop().map(|s| s.kind) {
            *d = Rc::unwrap_or_clone(new);
        }
    }

    /// `self._Node(v)`
    fn method(&mut self, m: &mut FuncDef, class: &Name) {
        let (mut wrong, mut uses) = (vec![], vec![]);
        let c = self.c;
        rewrite(&mut m.body, &mut |e| {
            let ExprKind::Attr { obj, name, optional: false } = &e.kind else { return };
            let own = |e: &Expr| matches!(&e.kind, ExprKind::Name(n) if matches!(&**n, "self" | "cls"));
            let of_self = match &obj.kind {
                _ if own(obj) => true,
                ExprKind::Call { callee, args } => matches!((&callee.kind, &args[..]), (ExprKind::Name(n), [a]) if &**n == "type" && own(&a.value)),
                ExprKind::Attr { obj, name, .. } => &*name.name == "__class__" && own(obj),
                _ => false,
            };
            let Some(n) = c.find(class, &name.name).filter(|_| of_self) else { return };
            if let Some(other) = c.replaced(class, &name.name) {
                wrong.push(unclear(name, n.rsplit_once('.').map_or("", |n| n.0), other));
                return;
            }
            uses.push((class.clone(), name.clone()));
            e.kind = ExprKind::Name(n);
        });
        self.diags.extend(wrong);
        self.uses.extend(uses);
        self.c.others(&mut m.body, Some(class));
        self.block(&mut m.body);
    }
}
