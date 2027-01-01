//! Attributes with a value in the class body belong to every object, as in `count: int = 0`. When
//! the program uses one through the class (`Dog.count += 1`) and never assigns it through an
//! object, there is one variable for the whole class, as in Python. The same for `items = []`, which
//! methods change in place: all objects see one list.

use crate::modules::Loaded;
use crate::scan::{child_blocks, each_child, mentions, pattern_names, stmt_exprs, sure_fields, target_names, Name};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;

fn is_place(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::List(_) | ExprKind::Dict(_) | ExprKind::Set(_) | ExprKind::ListComp { .. } | ExprKind::DictComp { .. } | ExprKind::SetComp { .. } => true,
        ExprKind::Call { callee, .. } => matches!(&callee.kind, ExprKind::Name(n) if matches!(&**n, "list" | "dict" | "set" | "deque" | "defaultdict" | "Counter" | "OrderedDict" | "daftar" | "kamus" | "himpunan")),
        _ => false,
    }
}

#[derive(Default)]
pub struct ClassAttrs {
    /// Base classes of each class of the program.
    bases: HashMap<Name, Vec<Name>>,
    /// (class, attribute) with a value in the class body
    declared: HashSet<(Name, Name)>,
    /// `Dog.count`
    used: HashSet<(Name, Name)>,
    /// `Dog.count = 1`
    assigned: HashSet<(Name, Name)>,
    /// `dog.count = 1`
    by_object: HashSet<Name>,
    /// `self.count = 1` in a method of this class
    by_self: HashSet<(Name, Name)>,
    /// `dog = Dog()`: the class, unless the program uses the name for something else too.
    vars: HashMap<Name, Option<Name>>,
    /// `items = []`, `table = {}` without a type
    places: HashSet<(Name, Name)>,
}

/// `log = []` where a subclass has another `log`, or some method gives its object a list of its own: every
/// object starts with the list of its class, which the module keeps.
pub fn keep_places(l: &mut Loaded) {
    let attrs = ClassAttrs::collect(l);
    if attrs.places.is_empty() {
        return;
    }
    for m in l.mods.iter_mut().filter(|m| !m.is_std) {
        for i in (0..m.ast.body.len()).rev() {
            let StmtKind::Class(c) = &mut m.ast.body[i].kind else { continue };
            let class = c.name.name.clone();
            let init = c.methods.iter().find(|m| &*m.name.name == "__init__").and_then(|m| sure_fields(&m.body)).unwrap_or_default();
            let kept = |f: &FieldDef| attrs.places.contains(&(class.clone(), f.name.name.clone())) && !init.contains(&f.name.name) && !attrs.is_shared(&class, &f.name.name);
            if !c.generics.is_empty() || !c.fields.iter().any(kept) {
                continue;
            }
            let mut new = vec![];
            for f in Rc::make_mut(c).fields.iter_mut().filter(|f| kept(f)) {
                let name = crate::decorate::name(&format!("__{class}_{}", f.name.name), f.name.span);
                let value = f.default.replace(name.clone()).expect("a place has a value");
                new.push(Stmt { kind: StmtKind::Assign { targets: vec![name], value }, span: f.name.span });
            }
            m.ast.body.splice(i..i, new);
        }
    }
}

impl ClassAttrs {
    pub fn collect(l: &Loaded) -> Self {
        let mut c = ClassAttrs::default();
        let user = || l.mods.iter().filter(|m| !m.is_std).flat_map(|m| &m.ast.body);
        for s in user() {
            if let StmtKind::Class(d) = &s.kind {
                let last = |b: &TypeExpr| match &b.kind {
                    TypeExprKind::Name { path, .. } => path.last().map(|p| p.name.clone()),
                    _ => None,
                };
                c.bases.insert(d.name.name.clone(), d.bases().filter_map(last).collect());
                let fields = d.fields.iter().filter(|f| f.default.is_some());
                c.declared.extend(fields.map(|f| (d.name.name.clone(), f.name.name.clone())));
                let places = d.fields.iter().filter(|f| f.ty.is_none() && !d.is_struct && f.default.as_ref().is_some_and(|e| is_place(e) && !mentions(e, &d.name.name)));
                c.places.extend(places.map(|f| (d.name.name.clone(), f.name.name.clone())));
            }
        }
        if c.declared.is_empty() {
            return c;
        }
        for s in user() {
            c.names(s);
        }
        for s in user() {
            c.stmt(s, None, None);
        }
        c
    }

    /// There is one variable for the class instead of a field in every object.
    pub fn is_shared(&self, class: &Name, attr: &Name) -> bool {
        let through = |set: &HashSet<(Name, Name)>| set.iter().any(|(c, a)| a == attr && self.inherits(c, class));
        // With another value in a subclass it depends on the object.
        let related = |c: &Name| c != class && (self.inherits(c, class) || self.inherits(class, c));
        let redefined = self.declared.iter().any(|(c, a)| a == attr && related(c));
        let own = self.by_self.iter().any(|(c, a)| a == attr && (c == class || related(c)));
        (through(&self.used) || self.places.contains(&(class.clone(), attr.clone()))) && !redefined && !own && !self.by_object.contains(attr)
    }

    pub fn is_assigned(&self, class: &Name, attr: &Name) -> bool {
        self.assigned.iter().any(|(c, a)| a == attr && self.inherits(c, class))
    }

    fn inherits(&self, class: &Name, base: &Name) -> bool {
        let mut line = vec![class];
        let mut at = 0;
        while let Some(c) = line.get(at) {
            if *c == base {
                return true;
            }
            for b in self.bases.get(*c).into_iter().flatten() {
                if !line.contains(&b) {
                    line.push(b);
                }
            }
            at += 1;
        }
        false
    }

    fn names(&mut self, s: &Stmt) {
        let mut others = vec![];
        let func = |f: &FuncDef, out: &mut Vec<Name>| out.extend(f.params.iter().map(|p| p.name.name.clone()));
        match &s.kind {
            StmtKind::Func(f) => {
                func(f, &mut others);
                f.body.iter().for_each(|s| self.names(s));
            }
            StmtKind::Class(c) => {
                for m in &c.methods {
                    func(m, &mut others);
                    m.body.iter().for_each(|s| self.names(s));
                }
            }
            StmtKind::Assign { targets, value } => {
                for t in targets {
                    match (&t.kind, &value.kind) {
                        (ExprKind::Name(n), ExprKind::Call { callee, .. }) if matches!(&callee.kind, ExprKind::Name(c) if self.bases.contains_key(c)) => {
                            let ExprKind::Name(c) = &callee.kind else { continue };
                            let known = self.vars.entry(n.clone()).or_insert_with(|| Some(c.clone()));
                            if known.as_ref() != Some(c) {
                                *known = None;
                            }
                        }
                        _ => {
                            let mut ns = vec![];
                            target_names(t, &mut ns);
                            others.extend(ns.into_iter().map(|n| n.0));
                        }
                    }
                }
            }
            StmtKind::Decl { target, .. } | StmtKind::For { target, .. } | StmtKind::AugAssign { target, .. } => {
                let mut ns = vec![];
                target_names(target, &mut ns);
                others.extend(ns.into_iter().map(|n| n.0));
            }
            StmtKind::Match { arms, .. } => arms.iter().flat_map(|a| &a.patterns).for_each(|p| pattern_names(p, &mut others)),
            _ => {}
        }
        others.into_iter().for_each(|n| {
            self.vars.insert(n, None);
        });
        child_blocks(s).into_iter().for_each(|b| b.iter().for_each(|s| self.names(s)));
    }

    /// The class an expression stands for. `class`: the one around it; `cls`: its name there.
    fn class_of(&self, e: &Expr, class: Option<&Name>, cls: Option<&Name>) -> Option<Name> {
        match &e.kind {
            ExprKind::Name(n) if Some(n) == cls => class.cloned(),
            ExprKind::Name(n) => self.bases.contains_key(n).then(|| n.clone()),
            ExprKind::Attr { obj, name, .. } => match &*name.name {
                "__class__" => matches!(&obj.kind, ExprKind::Name(n) if &**n == "self").then(|| class.cloned())?,
                // `shapes.Circle.LIMIT`
                _ => (matches!(obj.kind, ExprKind::Name(_)) && self.bases.contains_key(&name.name)).then(|| name.name.clone()),
            },
            ExprKind::Call { callee, args } => match (&callee.kind, &args[..]) {
                (ExprKind::Name(f), [Arg { value: Expr { kind: ExprKind::Name(x), .. }, .. }]) => {
                    (&**f == "type" && &**x == "self").then(|| class.cloned())?
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn stmt(&mut self, s: &Stmt, class: Option<&Name>, cls: Option<&Name>) {
        match &s.kind {
            StmtKind::Func(f) => return self.block(&f.body, class, cls),
            StmtKind::Class(c) => return c.methods.iter().for_each(|m| self.method(m, Some(&c.name.name))),
            StmtKind::Enum(e) => return e.methods.iter().for_each(|m| self.method(m, None)),
            StmtKind::Extend(e) => return e.methods.iter().for_each(|m| self.method(m, None)),
            StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| self.target(t, class, cls)),
            StmtKind::AugAssign { target, .. } | StmtKind::Decl { target, .. } => self.target(target, class, cls),
            StmtKind::For { target, .. } => self.target(target, class, cls),
            _ => {}
        }
        stmt_exprs(s).into_iter().for_each(|e| self.expr(e, class, cls));
        child_blocks(s).into_iter().for_each(|b| self.block(b, class, cls));
    }

    fn method(&mut self, m: &FuncDef, class: Option<&Name>) {
        self.block(&m.body, class, m.cls.as_ref().map(|c| &c.name));
    }

    fn block(&mut self, b: &Block, class: Option<&Name>, cls: Option<&Name>) {
        b.iter().for_each(|s| self.stmt(s, class, cls));
    }

    fn target(&mut self, t: &Expr, class: Option<&Name>, cls: Option<&Name>) {
        match &t.kind {
            ExprKind::Attr { obj, name, .. } => match self.class_of(obj, class, cls) {
                Some(c) => {
                    self.assigned.insert((c, name.name.clone()));
                }
                None => {
                    let of = match &obj.kind {
                        ExprKind::Name(n) if &**n == "self" => class.cloned(),
                        ExprKind::Name(n) => self.vars.get(n).cloned().flatten(),
                        _ => None,
                    };
                    match of {
                        Some(c) => self.by_self.insert((c, name.name.clone())),
                        None => self.by_object.insert(name.name.clone()),
                    };
                }
            },
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| self.target(t, class, cls)),
            ExprKind::Star(t) => self.target(t, class, cls),
            _ => {}
        }
    }

    fn expr(&mut self, e: &Expr, class: Option<&Name>, cls: Option<&Name>) {
        if let ExprKind::Attr { obj, name, .. } = &e.kind {
            if let Some(c) = self.class_of(obj, class, cls) {
                self.used.insert((c, name.name.clone()));
            }
        }
        if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &e.kind {
            self.block(b, class, cls);
        }
        each_child(e, &mut |x| self.expr(x, class, cls));
    }
}
