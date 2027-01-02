//! Attributes with a value in the class body belong to every object, as in `count: int = 0`. When
//! the program uses one through the class (`Dog.count += 1`) and never assigns it through an
//! object, there is one variable for the whole class, as in Python. The same for `items = []`, which
//! methods change in place: all objects see one list.

use crate::class_vars::{of_type, SET};
use crate::modules::Loaded;
use crate::scan::{child_blocks, children, each_target, mentions, pattern_names, stmt_exprs, sure_fields, Name};
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// `[]`, `{}`, `set()`, `deque()`
pub fn is_place(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::List(_) | ExprKind::Dict(_) | ExprKind::Set(_) | ExprKind::ListComp { .. } | ExprKind::DictComp { .. } | ExprKind::SetComp { .. } => true,
        ExprKind::Call { callee, .. } => matches!(&callee.kind, ExprKind::Name(n) if matches!(&**n, "list" | "dict" | "set" | "deque" | "defaultdict" | "Counter" | "OrderedDict" | "daftar" | "kamus" | "himpunan")),
        _ => false,
    }
}

pub fn is_class_var(t: &TypeExpr) -> bool {
    matches!(&t.kind, TypeExprKind::Name { path, .. } if path.last().is_some_and(|n| &*n.name == "ClassVar"))
}

#[derive(Default)]
pub struct ClassAttrs {
    /// Base classes of each class of the program.
    bases: HashMap<Name, Vec<Name>>,
    /// (class, attribute) with a value in the class body
    declared: HashSet<(Name, Name)>,
    /// `name: ClassVar[str]`
    class_vars: HashSet<(Name, Name)>,
    /// `Dog.count`
    used: HashSet<(Name, Name)>,
    /// `Dog.count = 1`
    assigned: HashSet<(Name, Name)>,
    /// `cls.count = 1` in a method of this class: the variable of the class itself or of one below it
    by_cls: HashSet<(Name, Name)>,
    /// `type(x).count`
    of_types: HashSet<Name>,
    /// `dog.count = 1`
    by_object: HashSet<Name>,
    /// `self.count = 1` in a method of this class
    by_self: HashSet<(Name, Name)>,
    /// `dog = Dog()`: the class, unless the program uses the name for something else too.
    vars: HashMap<Name, Option<Name>>,
    /// `dog.count = 1`: who has the attribute turns out when all variables are known.
    open: Vec<(Name, Name)>,
    /// `items = []`, `table = {}` without a type
    places: HashSet<(Name, Name)>,
    /// `cls.title = name`, where `cls` is a class that is a value
    sets: crate::ClassSets,
    /// `hasattr(cls, "key")`: the name, the class if it is known, and the place
    pub asked: Vec<(Name, Option<Name>, Span)>,
    /// `hasattr(x, name)`
    pub asks_any: bool,
}

/// `log = []` where a subclass has another `log`, or some method gives its object a list of its own: every
/// object starts with the list of its class, which the class keeps.
pub fn keep_places(l: &mut Loaded) {
    let mut attrs = ClassAttrs::of_classes(l);
    if attrs.places.is_empty() {
        return;
    }
    attrs.uses(l);
    for m in l.mods.iter_mut().filter(|m| !m.is_std) {
        for s in &mut m.ast.body {
            let StmtKind::Class(c) = &mut s.kind else { continue };
            let class = c.name.name.clone();
            let init = c.methods.iter().find(|m| &*m.name.name == "__init__").and_then(|m| sure_fields(&m.body)).unwrap_or_default();
            let kept = |f: &FieldDef| attrs.places.contains(&(class.clone(), f.name.name.clone())) && !init.contains(&f.name.name) && !attrs.is_shared(&class, &f.name.name);
            let found: Vec<usize> = (0..c.fields.len()).filter(|i| kept(&c.fields[*i])).collect();
            if c.generics.is_empty() && !found.is_empty() {
                let c = Rc::make_mut(c);
                found.into_iter().for_each(|i| crate::class_bodies::keep(c, i));
            }
        }
    }
}

/// Where a piece of code stands.
#[derive(Clone, Copy, Default)]
struct Around {
    /// The class around it, and its name there.
    class: Option<Name>,
    cls: Option<Name>,
    /// What gets a value here may be an object of a class.
    vars: bool,
}

fn user(l: &Loaded) -> impl Iterator<Item = &Stmt> {
    l.mods.iter().filter(|m| !m.is_std).flat_map(|m| &m.ast.body)
}

impl ClassAttrs {
    pub fn collect(l: &Loaded) -> Self {
        let mut c = ClassAttrs::of_classes(l);
        c.uses(l);
        c
    }

    /// Only what the bodies of the classes say.
    fn of_classes(l: &Loaded) -> Self {
        let mut c = ClassAttrs { sets: l.class_sets.clone(), ..ClassAttrs::default() };
        for s in user(l) {
            if let StmtKind::Class(d) = &s.kind {
                let last = |b: &TypeExpr| match &b.kind {
                    TypeExprKind::Name { path, .. } => path.last().map(|p| p.name.clone()),
                    _ => None,
                };
                c.bases.insert(d.name.name.clone(), d.bases().filter_map(last).collect());
                let fields = d.fields.iter().filter(|f| f.default.is_some());
                c.declared.extend(fields.map(|f| (d.name.name.clone(), f.name.name.clone())));
                let class_vars = d.fields.iter().filter(|f| f.ty.as_ref().is_some_and(is_class_var));
                c.class_vars.extend(class_vars.map(|f| (d.name.name.clone(), f.name.name.clone())));
                // What `@cached_property` keeps (`size@cache12`) belongs to each object.
                let places = d.fields.iter().filter(|f| f.ty.is_none() && !d.is_struct && !f.name.name.contains('@') && f.default.as_ref().is_some_and(|e| is_place(e) && !mentions(e, &d.name.name)));
                c.places.extend(places.map(|f| (d.name.name.clone(), f.name.name.clone())));
            }
        }
        c
    }

    /// What the rest of the program does with the attributes.
    fn uses(&mut self, l: &Loaded) {
        if self.bases.is_empty() {
            return;
        }
        for s in user(l) {
            self.stmt(s, Around { vars: true, ..Around::default() });
        }
        for (obj, attr) in std::mem::take(&mut self.open) {
            match self.vars.get(&obj) {
                Some(Some(c)) => _ = self.by_self.insert((*c, attr)),
                _ => _ = self.by_object.insert(attr),
            }
        }
    }

    pub fn has_any(&self) -> bool {
        !self.declared.is_empty() || !self.class_vars.is_empty()
    }

    /// There is one variable for the class instead of a field in every object.
    pub fn is_shared(&self, class: &Name, attr: &Name) -> bool {
        if attr.ends_with(SET) || self.class_vars.iter().any(|(c, a)| a == attr && self.inherits(class, c)) {
            return true;
        }
        let through = |set: &HashSet<(Name, Name)>| set.iter().any(|(c, a)| a == attr && self.inherits(c, class));
        let related = |c: &Name| c != class && (self.inherits(c, class) || self.inherits(class, c));
        let redefined = self.declared.iter().any(|(c, a)| a == attr && related(c));
        let own = self.by_self.iter().any(|(c, a)| a == attr && (c == class || related(c) || self.same_family(c, class, attr)));
        if own || self.by_object.contains(attr) {
            return false;
        }
        if redefined {
            // With another value in a subclass it depends on the object, and an assignment means the variable of a class.
            // So does the use of a list or dict: `registry = {}` in both with `cls.registry[name] = cls`.
            let in_family = |set: &HashSet<(Name, Name)>| set.iter().any(|(c, a)| a == attr && self.same_family(c, class, attr));
            return in_family(&self.assigned) || in_family(&self.places) && (self.of_types.contains(attr) || in_family(&self.used));
        }
        through(&self.used) || self.of_types.contains(attr) || self.places.contains(&(class.clone(), attr.clone()))
    }

    pub fn is_assigned(&self, class: &Name, attr: &Name) -> bool {
        self.assigned.iter().any(|(c, a)| a == attr && (self.inherits(c, class) || self.same_family(c, class, attr)))
    }

    /// Both classes have the attribute from the same class above, or one of them has it from the other.
    fn same_family(&self, a: &Name, b: &Name, attr: &Name) -> bool {
        let firsts = || self.declared.iter().chain(&self.class_vars).filter(|(c, n)| n == attr && self.is_first(c, attr));
        firsts().any(|(c, _)| self.inherits(a, c) && self.inherits(b, c))
    }

    /// `class` declares the attribute, and no class above it does.
    pub fn is_first(&self, class: &Name, attr: &Name) -> bool {
        let declares = |c: &Name| self.declared.iter().chain(&self.class_vars).any(|(d, a)| d == c && a == attr);
        declares(class) && !self.declared.iter().chain(&self.class_vars).any(|(c, a)| a == attr && c != class && self.inherits(class, c))
    }

    pub fn is_declared(&self, attr: &Name) -> bool {
        self.declared.iter().chain(&self.class_vars).any(|(_, a)| a == attr)
    }

    /// `Dog.count = 1`
    pub fn is_set_through(&self, class: &Name, attr: &Name) -> bool {
        self.assigned.contains(&(class.clone(), attr.clone()))
    }

    /// `cls.key = cls.__name__` in a method or `Dog.key = 1` where no class above says anything about `key`: the class and the
    /// name, the class above first.
    pub fn undeclared(&self) -> Vec<(Name, Name)> {
        let related = |a: &Name, b: &Name| self.inherits(a, b) || self.inherits(b, a);
        let known = |c: &Name, a: &Name| self.declared.iter().chain(&self.class_vars).any(|(d, n)| n == a && related(c, d));
        let of_objects = |c: &Name, a: &Name| self.by_object.contains(a) || self.by_self.iter().any(|(d, n)| n == a && related(c, d));
        let new = |(c, a): &&(Name, Name)| !a.starts_with("__") && !known(c, a) && !of_objects(c, a);
        let all: Vec<&(Name, Name)> = self.assigned.iter().filter(new).collect();
        let is_first = |c: &Name, a: &Name| !all.iter().any(|(d, n)| n == a && d != c && self.inherits(c, d));
        let mut out: Vec<(Name, Name)> = all.iter().filter(|(c, a)| is_first(c, a)).map(|x| (*x).clone()).collect();
        out.sort();
        out
    }

    pub fn assigned_names(&self) -> HashSet<Name> {
        self.assigned.iter().map(|a| a.1.clone()).filter(|a| self.is_declared(a)).collect()
    }

    pub fn declare(&mut self, class: &Name, attr: &Name) {
        self.declared.insert((class.clone(), attr.clone()));
    }

    /// `c` has the variable `attr` of a class above, and the program may assign it through `c`: the base class it comes from.
    pub fn follows(&self, c: &ClassDef, attr: &Name) -> Option<TypeExpr> {
        let class = &c.name.name;
        let has = |c: &Name| self.declared.iter().any(|(d, a)| a == attr && self.inherits(c, d));
        if self.declared.contains(&(class.clone(), attr.clone())) || c.is_struct {
            return None;
        }
        let set = self.assigned.contains(&(class.clone(), attr.clone())) || self.by_cls.iter().any(|(c, a)| a == attr && self.inherits(class, c));
        let base = c.bases().find(|b| matches!(&b.kind, TypeExprKind::Name { path, .. } if path.last().is_some_and(|n| has(&n.name))))?;
        let of = match &base.kind {
            TypeExprKind::Name { path, .. } => &path.last()?.name,
            _ => return None,
        };
        let shared = self.declared.iter().any(|(d, a)| a == attr && self.inherits(of, d) && self.is_shared(d, attr));
        (set && shared).then(|| base.clone())
    }

    pub fn inherits(&self, class: &Name, base: &Name) -> bool {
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

    /// The name stands for something else than an object that was made for it.
    fn other(&mut self, n: Name) {
        self.vars.insert(n, None);
    }

    fn others(&mut self, target: &Expr) {
        each_target(target, &mut |n, _| self.other(n));
    }

    /// `target = value`
    fn given(&mut self, target: &Expr, value: &Expr) {
        if let (ExprKind::Name(n), ExprKind::Call { callee, .. }) = (&target.kind, &value.kind) {
            if let ExprKind::Name(c) = &callee.kind {
                if self.bases.contains_key(c) {
                    let known = self.vars.entry(*n).or_insert(Some(*c));
                    if *known != Some(*c) {
                        *known = None;
                    }
                    return;
                }
            }
        }
        self.others(target);
    }

    /// The class an expression stands for.
    fn class_of(&self, e: &Expr, at: Around) -> Option<Name> {
        match &e.kind {
            ExprKind::Name(n) if Some(*n) == at.cls => at.class,
            ExprKind::Name(n) => self.bases.contains_key(n).then_some(*n),
            ExprKind::Attr { obj, name, .. } => match &*name.name {
                "__class__" => matches!(&obj.kind, ExprKind::Name(n) if &**n == "self").then_some(at.class)?,
                // `shapes.Circle.LIMIT`
                _ => (matches!(obj.kind, ExprKind::Name(_)) && self.bases.contains_key(&name.name)).then_some(name.name),
            },
            ExprKind::Call { callee, args } => match (&callee.kind, &args[..]) {
                (ExprKind::Name(f), [Arg { value: Expr { kind: ExprKind::Name(x), .. }, .. }]) => {
                    (&**f == "type" && &**x == "self").then_some(at.class)?
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn stmt(&mut self, s: &Stmt, at: Around) {
        match &s.kind {
            StmtKind::Func(f) => return self.function(f, at),
            StmtKind::Class(c) => return c.methods.iter().for_each(|m| self.method(m, Some(c.name.name), at)),
            StmtKind::Enum(e) => return e.methods.iter().for_each(|m| self.method(m, None, Around::default())),
            StmtKind::Extend(e) => return e.methods.iter().for_each(|m| self.method(m, None, Around::default())),
            StmtKind::Assign { targets, value } => {
                for t in targets {
                    self.target(t, at);
                    if at.vars {
                        self.given(t, value);
                    }
                }
            }
            StmtKind::AugAssign { target, .. } | StmtKind::Decl { target, .. } | StmtKind::For { target, .. } => {
                self.target(target, at);
                if at.vars {
                    self.others(target);
                }
            }
            StmtKind::Match { arms, .. } if at.vars => {
                let mut names = vec![];
                arms.iter().flat_map(|a| &a.patterns).for_each(|p| pattern_names(p, &mut names));
                names.into_iter().for_each(|n| self.other(n));
            }
            _ => {}
        }
        stmt_exprs(s).for_each(|e| self.expr(e, at));
        child_blocks(s).for_each(|b| self.block(b, at));
    }

    fn method(&mut self, m: &FuncDef, class: Option<Name>, at: Around) {
        self.function(m, Around { class, cls: m.cls.as_ref().map(|c| c.name), ..at });
    }

    fn function(&mut self, f: &FuncDef, at: Around) {
        if at.vars {
            f.params.iter().for_each(|p| self.other(p.name.name));
        }
        self.block(&f.body, at);
    }

    fn block(&mut self, b: &Block, at: Around) {
        b.iter().for_each(|s| self.stmt(s, at));
    }

    fn target(&mut self, t: &Expr, at: Around) {
        match &t.kind {
            ExprKind::Attr { obj, name, .. } => match self.class_of(obj, at) {
                Some(c) => {
                    if !matches!(&obj.kind, ExprKind::Name(n) if *n == c) {
                        self.by_cls.insert((c, name.name));
                    }
                    self.assigned.insert((c, name.name));
                }
                None if of_type(t).is_some() || self.sets.contains_key(&t.span) => {
                    self.of_types.insert(name.name);
                }
                None => match &obj.kind {
                    ExprKind::Name(n) if &**n == "self" => match at.class {
                        Some(c) => _ = self.by_self.insert((c, name.name)),
                        None => _ = self.by_object.insert(name.name),
                    },
                    ExprKind::Name(n) => self.open.push((*n, name.name)),
                    _ => _ = self.by_object.insert(name.name),
                },
            },
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| self.target(t, at)),
            ExprKind::Star(t) => self.target(t, at),
            _ => {}
        }
    }

    fn expr(&mut self, e: &Expr, at: Around) {
        match &e.kind {
            ExprKind::Call { callee, args } => match (&callee.kind, &args[..]) {
                (ExprKind::Name(f), [x, Arg { value: Expr { kind: ExprKind::Str(n), .. }, .. }]) if &**f == crate::reflect::HAS => {
                    let of = match &x.value.kind {
                        ExprKind::Name(n) if &**n == "self" => at.class,
                        _ => self.class_of(&x.value, at),
                    };
                    self.asked.push((Name::new(n), of, e.span));
                }
                (ExprKind::Name(f), _) => self.asks_any |= &**f == "hasattr",
                _ => {}
            },
            ExprKind::Attr { obj, name, .. } => {
                if let Some(c) = self.class_of(obj, at) {
                    self.used.insert((c, name.name));
                } else if of_type(e).is_some() {
                    self.of_types.insert(name.name);
                }
            }
            // Its variables are none of those that `vars` is about.
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => self.block(b, Around { vars: false, ..at }),
            _ => {}
        }
        children(e, |x| self.expr(x, at));
    }
}
