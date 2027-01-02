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

/// The names of the base classes without the modules in front.
pub fn base_names(c: &ClassDef) -> impl Iterator<Item = Name> + '_ {
    let last = |b: &TypeExpr| if let TypeExprKind::Name { path, .. } = &b.kind { path.last().map(|p| p.name) } else { None };
    c.bases().filter_map(last)
}

/// Classes and one of their attributes each.
type Pairs = HashSet<(Name, Name)>;

#[derive(Default)]
pub struct ClassAttrs {
    /// Base classes of each class of the program.
    bases: HashMap<Name, Vec<Name>>,
    /// The other direction: the classes directly below each one.
    children: HashMap<Name, Vec<Name>>,
    /// (class, attribute) with a value in the class body
    declared: Pairs,
    /// `name: ClassVar[str]`
    class_vars: Pairs,
    /// What these two sets have for each class.
    declaring: HashMap<Name, Vec<Name>>,
    /// Every attribute in one of them.
    names: HashSet<Name>,
    /// `Dog.count`
    used: Pairs,
    /// `Dog.count = 1`
    assigned: Pairs,
    /// `cls.count = 1` in a method of this class: the variable of the class itself or of one below it
    by_cls: Pairs,
    /// `type(x).count`
    of_types: HashSet<Name>,
    /// `dog.count = 1`
    by_object: HashSet<Name>,
    /// `self.count = 1` in a method of this class
    by_self: Pairs,
    /// `dog = Dog()`: the class, unless the program uses the name for something else too.
    vars: HashMap<Name, Option<Name>>,
    /// `dog.count = 1`: who has the attribute turns out when all variables are known.
    open: Vec<(Name, Name)>,
    /// `items = []`, `table = {}` without a type
    places: Pairs,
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

/// The class and all that `next` leads to from there.
fn reach(class: Name, next: &HashMap<Name, Vec<Name>>) -> Vec<Name> {
    let mut all = vec![class];
    let mut seen: HashSet<Name> = HashSet::default();
    let mut at = 0;
    while let Some(c) = all.get(at) {
        for b in next.get(c).into_iter().flatten() {
            if *b != class && seen.insert(*b) {
                all.push(*b);
            }
        }
        at += 1;
    }
    all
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
                let class = d.name.name;
                c.bases.insert(class, base_names(d).collect());
                for f in &d.fields {
                    let (name, is_var) = (f.name.name, f.ty.as_ref().is_some_and(is_class_var));
                    if is_var {
                        c.class_vars.insert((class, name));
                    }
                    if f.default.is_some() {
                        c.declared.insert((class, name));
                    }
                    if is_var || f.default.is_some() {
                        c.declaring.entry(class).or_default().push(name);
                        c.names.insert(name);
                    }
                }
                // What `@cached_property` keeps (`size@cache12`) belongs to each object.
                let places = d.fields.iter().filter(|f| f.ty.is_none() && !d.is_struct && !f.name.name.contains('@') && f.default.as_ref().is_some_and(|e| is_place(e) && !mentions(e, &class)));
                c.places.extend(places.map(|f| (class, f.name.name)));
            }
        }
        for (class, bases) in &c.bases {
            bases.iter().for_each(|b| c.children.entry(*b).or_default().push(*class));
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
        let (above, below) = (self.above(*class), self.below(*class));
        let any = |set: &Pairs, classes: &[Name]| classes.iter().any(|c| set.contains(&(*c, *attr)));
        if attr.ends_with(SET) || any(&self.class_vars, &above) {
            return true;
        }
        let redefined = above.iter().chain(&below).any(|c| c != class && self.declared.contains(&(*c, *attr)));
        let own = any(&self.by_self, &above) || any(&self.by_self, &below) || self.in_family(&self.by_self, class, attr);
        if own || self.by_object.contains(attr) {
            return false;
        }
        if redefined {
            // With another value in a subclass it depends on the object, and an assignment means the variable of a class.
            // So does the use of a list or dict: `registry = {}` in both with `cls.registry[name] = cls`.
            let in_family = |set: &Pairs| self.in_family(set, class, attr);
            return in_family(&self.assigned) || in_family(&self.places) && (self.of_types.contains(attr) || in_family(&self.used));
        }
        any(&self.used, &below) || self.of_types.contains(attr) || self.places.contains(&(*class, *attr))
    }

    pub fn is_assigned(&self, class: &Name, attr: &Name) -> bool {
        self.below(*class).iter().any(|c| self.assigned.contains(&(*c, *attr))) || self.in_family(&self.assigned, class, attr)
    }

    /// `set` has the attribute for a class that has it from the same class above as `class`.
    fn in_family(&self, set: &Pairs, class: &Name, attr: &Name) -> bool {
        let firsts = self.above(*class).into_iter().filter(|c| self.is_first(c, attr));
        !set.is_empty() && firsts.into_iter().any(|c| self.below(c).iter().any(|c| set.contains(&(*c, *attr))))
    }

    fn declares(&self, class: &Name, attr: &Name) -> bool {
        self.declared.contains(&(*class, *attr)) || self.class_vars.contains(&(*class, *attr))
    }

    /// `class` declares the attribute, and no class above it does.
    pub fn is_first(&self, class: &Name, attr: &Name) -> bool {
        self.declares(class, attr) && !self.above(*class).iter().any(|c| c != class && self.declares(c, attr))
    }

    pub fn is_declared(&self, attr: &Name) -> bool {
        self.names.contains(attr)
    }

    /// All attributes that the class itself declares.
    pub fn declared_by(&self, class: &Name) -> &[Name] {
        self.declaring.get(class).map_or(&[], |a| a)
    }

    /// `Dog.count = 1`
    pub fn is_set_through(&self, class: &Name, attr: &Name) -> bool {
        self.assigned.contains(&(*class, *attr))
    }

    /// `cls.key = cls.__name__` in a method or `Dog.key = 1` where no class above says anything about `key`: the class and the
    /// name, the class above first.
    pub fn undeclared(&self) -> Vec<(Name, Name)> {
        let known = |c: &Name, a: &Name| self.related(*c).iter().any(|d| self.declares(d, a) || self.by_self.contains(&(*d, *a)));
        let new = |(c, a): &&(Name, Name)| !a.starts_with("__") && !self.by_object.contains(a) && !known(c, a);
        let all: Pairs = self.assigned.iter().filter(new).copied().collect();
        let is_first = |(c, a): &&(Name, Name)| !self.above(*c).iter().any(|d| d != c && all.contains(&(*d, *a)));
        let mut out: Vec<(Name, Name)> = all.iter().filter(is_first).copied().collect();
        out.sort();
        out
    }

    pub fn assigned_names(&self) -> HashSet<Name> {
        self.assigned.iter().map(|a| a.1).filter(|a| self.is_declared(a)).collect()
    }

    pub fn declare(&mut self, class: &Name, attr: &Name) {
        self.declared.insert((*class, *attr));
        self.declaring.entry(*class).or_default().push(*attr);
        self.names.insert(*attr);
    }

    /// `c` has the variable `attr` of a class above, and the program may assign it through `c`: the base class it comes from.
    pub fn follows(&self, c: &ClassDef, attr: &Name) -> Option<TypeExpr> {
        let class = &c.name.name;
        let declared = |c: &&Name| self.declared.contains(&(**c, *attr));
        if declared(&class) || c.is_struct {
            return None;
        }
        let has = |c: &Name| self.above(*c).iter().any(|c| declared(&c));
        let set = self.assigned.contains(&(*class, *attr)) || self.above(*class).iter().any(|c| self.by_cls.contains(&(*c, *attr)));
        let base = c.bases().find(|b| matches!(&b.kind, TypeExprKind::Name { path, .. } if path.last().is_some_and(|n| has(&n.name))))?;
        let of = match &base.kind {
            TypeExprKind::Name { path, .. } => &path.last()?.name,
            _ => return None,
        };
        let shared = self.above(*of).iter().filter(declared).any(|d| self.is_shared(d, attr));
        (set && shared).then(|| base.clone())
    }

    pub fn inherits(&self, class: &Name, base: &Name) -> bool {
        self.above(*class).contains(base)
    }

    /// The class and everything above it.
    pub fn above(&self, class: Name) -> Vec<Name> {
        reach(class, &self.bases)
    }

    /// The class and everything below it.
    pub fn below(&self, class: Name) -> Vec<Name> {
        reach(class, &self.children)
    }

    /// The class and everything above and below it.
    pub fn related(&self, class: Name) -> Vec<Name> {
        let mut all = self.above(class);
        all.extend(self.below(class).into_iter().skip(1));
        all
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
