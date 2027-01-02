//! `[Duck(), Person()]`, `x: Num | Add`: classes without a common base class that are used in the
//! same place get one, called `Duck | Person`. What all of them have works on it, see `implied`.
//!
//! Annotations tell this in advance. Everything else is found by the checker: it notes the classes
//! that did not go together, and the program is checked once more with the new base class.

use crate::modules::{Loaded, ModId};
use crate::rebind::{self, Site};
use crate::scan::Name;
use std::collections::BTreeSet;
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// Two classes that did not go together.
pub type Pair = (ModId, Name, ModId, Name);

pub struct Unions {
    /// The modules as they were written.
    plain: Vec<Option<Block>>,
    /// The same before `callables`.
    before: Option<Vec<Option<Block>>>,
    groups: Vec<Vec<BTreeSet<Name>>>,
    /// Number of variables made by `split`.
    variables: usize,
}

impl Unions {
    pub fn new(l: &mut Loaded) -> Unions {
        let plain = l.mods.iter().map(|m| (!m.is_std).then(|| m.ast.body.clone())).collect();
        let mut u = Unions { plain, before: None, groups: vec![vec![]; l.mods.len()], variables: 0 };
        for m in 0..l.mods.len() {
            let Some(body) = u.plain[m].as_ref().filter(|_| l.mods[m].unions) else { continue };
            let (classes, short) = (classes(body), shorts(body));
            let mut wanted = vec![];
            each_type(&mut body.clone(), false, &mut |t| {
                if let Some(cs) = members(t, &short).filter(|cs| cs.iter().all(|c| classes.contains_key(c))) {
                    wanted.push(cs);
                }
            });
            for w in wanted {
                for pair in w.windows(2) {
                    u.add(m, &pair[0], &pair[1]);
                }
            }
            u.rebuild(l, m);
        }
        u
    }

    /// A module of the library was added there.
    pub fn insert(&mut self, at: usize) {
        self.plain.insert(at, None);
        self.before.iter_mut().for_each(|b| b.insert(at, None));
        self.groups.insert(at, vec![]);
    }

    /// Takes in what the checker found. False: nothing new.
    pub fn learn(&mut self, l: &mut Loaded, pairs: &[Pair]) -> bool {
        let mut new = BTreeSet::new();
        for (m, a, n, b) in pairs {
            let m = m.0 as usize;
            if m == n.0 as usize && self.plain[m].is_some() && self.add(m, a, b) {
                new.insert(m);
            }
        }
        for m in &new {
            self.rebuild(l, *m);
        }
        l.implied = Default::default();
        !new.is_empty()
    }

    /// Assignments that did not fit, or, without `sure`, for which nobody knows: values that never meet get variables of
    /// their own. False: there are none.
    pub fn split(&mut self, l: &mut Loaded, sites: &[Site], sure: bool) -> bool {
        let mut new = BTreeSet::new();
        for (m, name, at) in sites {
            let m = m.0 as usize;
            if self.plain[m].as_mut().is_some_and(|b| rebind::split(b, name, *at, sure, &mut self.variables)) {
                new.insert(m);
            }
        }
        for m in &new {
            self.rebuild(l, *m);
        }
        l.implied = Default::default();
        !new.is_empty()
    }

    /// Variables with lists of ints whose later values have floats: they hold floats from the start. False: there are none.
    pub fn float_lists(&mut self, l: &mut Loaded, sites: &[Site]) -> bool {
        let mut new = BTreeSet::new();
        for (m, name, at) in sites {
            let m = m.0 as usize;
            if self.plain[m].as_mut().is_some_and(|b| rebind::float_list(b, name, *at, &mut self.variables)) {
                new.insert(m);
            }
        }
        new.iter().for_each(|m| self.rebuild(l, *m));
        l.implied = Default::default();
        !new.is_empty()
    }

    /// Parameters that get values of any kind later have a variable of their own. False: there are none.
    pub fn own_params(&mut self, l: &mut Loaded, sites: &[Site]) -> bool {
        let mut new = BTreeSet::new();
        for (m, name, at) in sites {
            let m = m.0 as usize;
            if self.plain[m].as_mut().is_some_and(|b| rebind::own_param(b, name, *at, &mut self.variables)) {
                new.insert(m);
            }
        }
        new.iter().for_each(|m| self.rebuild(l, *m));
        if !new.is_empty() {
            l.implied = Default::default();
        }
        !new.is_empty()
    }

    /// Objects in the place of functions with default values that are used as values. False: there are none.
    pub fn callables(&mut self, l: &mut Loaded) -> bool {
        let mut new = false;
        self.lambdas(l);
        self.before = Some(self.plain.clone());
        for m in 0..self.plain.len() {
            if self.plain[m].as_mut().is_some_and(|b| crate::callables::run(b, &mut self.variables)) {
                self.rebuild(l, m);
                new = true;
            }
        }
        l.implied = Default::default();
        new
    }

    /// Lambdas with default values become functions with a name: a function value has no default values.
    pub fn lambdas(&mut self, l: &mut Loaded) {
        for m in 0..self.plain.len() {
            if self.plain[m].as_mut().is_some_and(|b| crate::star_lambdas::with_defaults(b, &mut self.variables)) {
                self.rebuild(l, m);
                l.implied = Default::default();
            }
        }
    }

    /// The functions again instead of the objects.
    pub fn no_callables(&mut self, l: &mut Loaded) {
        let Some(plain) = self.before.take() else { return };
        self.plain = plain;
        (0..self.plain.len()).filter(|m| self.plain[*m].is_some()).collect::<Vec<_>>().into_iter().for_each(|m| self.rebuild(l, m));
        l.implied = Default::default();
    }

    fn add(&mut self, m: usize, a: &Name, b: &Name) -> bool {
        let known = classes(self.plain[m].as_ref().expect("a module of the program"));
        // `Duck | Person` stands for its parts.
        let parts = |n: &Name| -> Vec<Name> { n.split(" | ").map(|p| root(&p.into(), &known)).collect() };
        let all: Vec<Name> = parts(a).into_iter().chain(parts(b)).collect();
        if all.iter().any(|n| !free(n, &known)) {
            return false;
        }
        let (mut same, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.groups[m]).into_iter().partition(|g| all.iter().any(|n| g.contains(n)));
        let old = same.iter().map(|g| g.len()).max().unwrap_or(1);
        let mut group = same.pop().unwrap_or_default();
        group.extend(same.into_iter().flatten().chain(all));
        let new = group.len() > old;
        self.groups[m] = rest;
        if group.len() > 1 {
            self.groups[m].push(group);
        }
        new
    }

    fn rebuild(&mut self, l: &mut Loaded, m: usize) {
        let mut body = self.plain[m].clone().expect("a module of the program");
        let known = classes(&body);
        let mut top: HashMap<Name, Name> = HashMap::default();
        for g in &self.groups[m] {
            let title: Name = g.iter().map(|n| &**n).collect::<Vec<_>>().join(" | ").into();
            top.extend(g.iter().map(|n| (n.clone(), title.clone())));
        }
        let up = |n: &Name| known.get(n).and_then(|c| base(c)).filter(|b| known.contains_key(b)).or_else(|| top.get(n).cloned());
        let equal = |c: &ClassDef| c.methods.iter().any(|m| is_eq(m));
        let compared: HashSet<Name> = known.values().filter(|c| equal(c)).filter_map(|c| top.get(&root(&c.name.name, &known)).cloned()).collect();
        let mut made: Vec<Stmt> = vec![];
        for s in &mut body {
            let StmtKind::Class(c) = &mut s.kind else { continue };
            if let Some(title) = top.get(&root(&c.name.name, &known)).filter(|t| compared.contains(*t) && equal(c)) {
                Rc::make_mut(c).methods.iter_mut().filter(|m| is_eq(m)).for_each(|m| accept_all(Rc::make_mut(m), title));
            }
            let Some(title) = top.get(&c.name.name) else { continue };
            let at = c.name.span;
            Rc::make_mut(c).base = Some(named(title, at));
            if !made.iter().any(|s| matches!(&s.kind, StmtKind::Class(c) if c.name.name == *title)) {
                made.push(hidden(title, compared.contains(title), l.reflects, at));
            }
        }
        body.extend(made);
        for g in &self.groups[m] {
            let in_group = |c: &ClassDef| g.contains(&root(&c.name.name, &known));
            let members = known.values().filter(|c| in_group(c));
            let sets = members.flat_map(|c| &c.methods).map(|m| &m.name.name).filter(|n| n.starts_with(crate::attr_hooks::SET)).cloned().collect::<BTreeSet<_>>();
            if sets.is_empty() {
                continue;
            }
            for s in &mut body {
                if let StmtKind::Class(c) = &mut s.kind {
                    if g.contains(&c.name.name) {
                        crate::attr_hooks::plain_sets(Rc::make_mut(c), &sets);
                    }
                }
            }
        }
        if !l.mods[m].unions {
            l.mods[m].ast.body = body;
            return;
        }
        let short = shorts(&body);
        each_type(&mut body, true, &mut |t| {
            let Some(cs) = members(t, &short).filter(|cs| cs.iter().all(|c| known.contains_key(c))) else { return };
            // The nearest class that is a base class of all of them.
            let line = |n: &Name| std::iter::successors(Some(n.clone()), |n| up(n)).take(100).collect::<Vec<_>>();
            let rest: Vec<Vec<Name>> = cs[1..].iter().map(line).collect();
            let Some(common) = line(&cs[0]).into_iter().find(|c| rest.iter().all(|l| l.contains(c))) else { return };
            let none = matches!(&t.kind, TypeExprKind::Name { args, .. } if args.iter().any(is_none));
            let ty = named(&common, t.span);
            *t = if none { TypeExpr { kind: TypeExprKind::Optional(ty.into()), span: t.span } } else { ty };
        });
        l.mods[m].ast.body = body;
    }
}

fn named(n: &Name, span: Span) -> TypeExpr {
    TypeExpr { kind: TypeExprKind::Name { path: vec![Ident { name: n.clone(), span }], args: vec![] }, span }
}

fn is_eq(m: &FuncDef) -> bool {
    &*m.name.name == "__eq__" && m.params.len() == 2
}

/// `def __eq__(self, other: A)` can be called with an object of any of the classes.
fn accept_all(m: &mut FuncDef, title: &Name) {
    let Some(own) = m.params[1].ty.clone() else { return };
    let TypeExprKind::Name { path, .. } = &own.kind else { return };
    let e = |kind| Expr { kind, span: own.span };
    let name = |n: &Name| e(ExprKind::Name(n.clone()));
    let args = [m.params[1].name.name.clone(), path[path.len() - 1].name.clone()].iter().map(|n| Arg { name: None, value: name(n) }).collect();
    let is_own = e(ExprKind::Call { callee: name(&"isinstance".into()).into(), args });
    let no = Stmt { kind: StmtKind::Return(Some(e(ExprKind::Bool(false)))), span: own.span };
    let first = StmtKind::If { branches: vec![(e(ExprKind::Not(is_own.into())), vec![no])], orelse: None };
    m.body.insert(0, Stmt { kind: first, span: own.span });
    m.params[1].ty = Some(named(title, own.span));
}

/// `compared`: some of the classes have `__eq__`; the others are equal only to themselves.
fn hidden(name: &Name, compared: bool, reflects: bool, span: Span) -> Stmt {
    let e = |kind| Expr { kind, span };
    let ident = |n: &str| Ident { name: n.into(), span };
    let var = |n: &str| e(ExprKind::Name(n.into()));
    let param = |n: &str, ty| Param { name: ident(n), ty, default: None, star: false, named: false, rest: false };
    let same = e(ExprKind::Compare(var("self").into(), vec![(CmpOp::Is, var("other"))]));
    let equal = FuncDef {
        name: ident("__eq__"),
        generics: vec![],
        params: vec![param("self", None), param("other", Some(named(name, span)))],
        ret: Some(named(&"bool".into(), span)),
        body: vec![Stmt { kind: StmtKind::Return(Some(same)), span }].into(),
        export: false,
        is_async: false,
        decorators: vec![],
        cls: None,
        doc: None,
        span,
    };
    let c = ClassDef {
        name: Ident { name: name.clone(), span },
        generics: vec![],
        is_struct: false,
        base: None,
        more: vec![],
        unsaid: vec![],
        options: vec![],
        protocol: false,
        fields: vec![],
        consts: vec![],
        methods: compared.then(|| Rc::new(equal)).into_iter().chain(reflects.then(|| crate::open_attrs::methods(span)).into_iter().flatten()).collect(),
        decorators: vec![],
        doc: None,
        span,
    };
    Stmt { kind: StmtKind::Class(Rc::new(c)), span }
}

fn classes(body: &Block) -> HashMap<Name, Rc<ClassDef>> {
    let class = |s: &Stmt| match &s.kind {
        StmtKind::Class(c) => Some((c.name.name.clone(), c.clone())),
        _ => None,
    };
    body.iter().filter_map(class).collect()
}

fn base(c: &ClassDef) -> Option<Name> {
    match &c.base.as_ref()?.kind {
        TypeExprKind::Name { path, .. } if path.len() == 1 => Some(path[0].name.clone()),
        _ => None,
    }
}

fn root(n: &Name, known: &HashMap<Name, Rc<ClassDef>>) -> Name {
    let mut at = n.clone();
    for _ in 0..100 {
        match known.get(&at).and_then(|c| base(c)).filter(|b| known.contains_key(b)) {
            Some(b) => at = b,
            None => break,
        }
    }
    at
}

/// The class can get a base class.
fn free(n: &Name, known: &HashMap<Name, Rc<ClassDef>>) -> bool {
    known.get(n).is_some_and(|c| c.base.is_none() && c.generics.is_empty() && !c.is_struct)
}

fn is_none(t: &TypeExpr) -> bool {
    matches!(&t.kind, TypeExprKind::Name { path, .. } if &*path[0].name == "none")
}

/// `Expr = Union[Num, Add]`
fn shorts(body: &Block) -> HashMap<Name, Vec<Name>> {
    let mut out = HashMap::default();
    for s in body {
        if let StmtKind::TypeAlias { name, ty, .. } = &s.kind {
            if let Some(names) = members(ty, &out) {
                out.insert(name.name.clone(), names);
            }
        }
    }
    out
}

/// The names in `Union[A, B, None]`.
fn members(t: &TypeExpr, short: &HashMap<Name, Vec<Name>>) -> Option<Vec<Name>> {
    let TypeExprKind::Name { path, args } = &t.kind else { return None };
    if &*path[path.len() - 1].name != "Union" {
        return None;
    }
    let name = |t: &TypeExpr| match &t.kind {
        TypeExprKind::Name { path, args } if path.len() == 1 && args.is_empty() => Some(path[0].name.clone()),
        _ => None,
    };
    let names: Option<Vec<Name>> = args.iter().filter(|t| !is_none(t)).map(name).collect();
    let long = |n: Name| short.get(&n).cloned().unwrap_or_else(|| vec![n]);
    names.filter(|n| !n.is_empty()).map(|n| n.into_iter().flat_map(long).collect())
}

fn mentions_union(s: &Stmt) -> bool {
    let mut any = false;
    each_type(&mut vec![s.clone()], false, &mut |t| any |= members(t, &HashMap::default()).is_some());
    any
}

/// Calls `f` for every type in a block, inner ones first. `change`: functions and classes are copied if they
/// contain a union.
pub fn each_type(b: &mut Block, change: bool, f: &mut dyn FnMut(&mut TypeExpr)) {
    for s in b {
        if change && !mentions_union(s) {
            continue;
        }
        match &mut s.kind {
            StmtKind::Func(d) => func(d, change, f),
            StmtKind::Class(c) => {
                let c = Rc::make_mut(c);
                c.base.iter_mut().chain(&mut c.more).for_each(|t| ty(t, f));
                c.fields.iter_mut().filter_map(|x| x.ty.as_mut()).for_each(|t| ty(t, f));
                c.consts.iter_mut().filter_map(|x| x.1.as_mut()).for_each(|t| ty(t, f));
                c.methods.iter_mut().for_each(|m| func(m, change, f));
            }
            StmtKind::Enum(e) => {
                let e = Rc::make_mut(e);
                e.methods.iter_mut().for_each(|m| func(m, change, f));
            }
            StmtKind::Extend(e) => Rc::make_mut(e).methods.iter_mut().for_each(|m| func(m, change, f)),
            StmtKind::Decl { ty: Some(t), .. } | StmtKind::TypeAlias { ty: t, .. } => ty(t, f),
            _ => {}
        }
        crate::decorate::blocks_mut(s, &mut |b| each_type(b, change, f));
    }
}

fn func(d: &mut Rc<FuncDef>, change: bool, f: &mut dyn FnMut(&mut TypeExpr)) {
    let d = Rc::make_mut(d);
    d.params.iter_mut().filter_map(|p| p.ty.as_mut()).for_each(|t| ty(t, f));
    d.ret.iter_mut().for_each(|t| ty(t, f));
    each_type(&mut d.body, change, f);
}

fn ty(t: &mut TypeExpr, f: &mut dyn FnMut(&mut TypeExpr)) {
    match &mut t.kind {
        TypeExprKind::Name { args, .. } => args.iter_mut().for_each(|a| ty(a, f)),
        TypeExprKind::Optional(t) | TypeExprKind::Weak(t) => ty(t, f),
        TypeExprKind::Tuple(ts) => ts.iter_mut().for_each(|t| ty(t, f)),
        TypeExprKind::Func { params, ret } => {
            params.iter_mut().for_each(|t| ty(t, f));
            ret.iter_mut().for_each(|t| ty(t, f));
        }
    }
    f(t);
}
