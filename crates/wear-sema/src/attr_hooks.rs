//! `__getattr__(self, name)` and `__setattr__(self, name, value)`.
//!
//! The names of attributes stand in the program, so these methods exist once for every name: `c.color`
//! calls `__getattr__ color`, where the parameter is the text `"color"`. Tests of the name are decided
//! here, `getattr(self._target, name)` is `self._target.color`, and every attribute has its own type.

use crate::decorate::{attr, blocks_mut, call, exprs_mut, ident, name, parts_mut};
use crate::modules::{Loaded, ModId};
use crate::scan::{self, Name};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

pub const GET: &str = "__getattr__";
pub const SET: &str = "__setattr__";
/// `x.name(1, 2)`, where `__getattr__` returns something that can be called: with the arguments.
pub const CALL: &str = "__getattr__()";
/// Whether `__getattr__` knows the name, for `hasattr`.
pub const HAS: &str = "__hasattr__";

/// In place of the name of an attribute: the method that takes any name.
pub const ANY: &str = "*";

/// The method for one attribute.
pub fn hook(kind: &str, attr: &str) -> String {
    format!("{kind} {attr}")
}

/// `Proxy.__getattr__("speed")`
pub fn show(f: &str, attr: &str, args: &str) -> String {
    if let Some(f) = f.strip_suffix("()") {
        return format!("{f}(\"{attr}\")({args})");
    }
    let comma = if args.is_empty() { "" } else { ", " };
    format!("{f}(\"{attr}\"{comma}{args})")
}

/// One of the methods as it stands in the source.
pub struct Hook {
    module: usize,
    class: Name,
    def: Rc<FuncDef>,
}

impl Hook {
    pub fn of(self, m: ModId) -> Hook {
        Hook { module: m.0 as usize, ..self }
    }
}

/// Remembers the methods of a module before the other passes change `getattr` and `object.__setattr__`.
/// They are only compiled as they are if the program calls them itself.
pub fn take(body: &mut Block) -> Vec<Hook> {
    hook_above(body);
    let mut out = vec![];
    for s in body {
        let StmtKind::Class(c) = &mut s.kind else { continue };
        let is_hook = |m: &FuncDef| matches!((&*m.name.name, m.params.len()), (GET, 2) | (SET, 3)) && m.decorators.is_empty() && !m.params[1].star;
        if !c.methods.iter().any(|m| is_hook(m)) {
            continue;
        }
        let class = c.name.name.clone();
        for m in Rc::make_mut(c).methods.iter_mut().filter(|m| is_hook(m)) {
            out.push(Hook { module: 0, class: class.clone(), def: m.clone() });
            let m = Rc::make_mut(m);
            m.span = m.name.span;
        }
        if let Some(get) = Rc::make_mut(c).methods.iter().find(|m| is_hook(m) && &*m.name.name == GET) {
            let asked = asked(ANY, get.name.span);
            Rc::make_mut(c).methods.push(Rc::new(asked));
        }
    }
    out
}

/// `shape.size = 3` has to call the `__setattr__` of a class below `Shape` as well. So `Shape` gets one that only sets.
fn hook_above(body: &mut Block) {
    let known: HashMap<Name, Rc<ClassDef>> = classes(body).map(|c| (c.name.name.clone(), c.clone())).collect();
    let sets = |c: &ClassDef| c.methods.iter().any(|m| &*m.name.name == SET);
    let frozen = |c: &ClassDef| c.decorators.iter().any(|d| matches!(&d.expr.kind, ExprKind::Call { args, .. } if args.iter().any(|a| a.name.as_ref().is_some_and(|n| &*n.name == "frozen"))));
    let mut tops = BTreeSet::new();
    for c in known.values().filter(|c| sets(c)) {
        let above = |c: &Rc<ClassDef>| match &c.base.as_ref()?.kind {
            TypeExprKind::Name { path, .. } if path.len() == 1 => known.get(&path[0].name).cloned(),
            _ => None,
        };
        let line: Vec<Rc<ClassDef>> = std::iter::successors(above(c), above).take(known.len()).collect();
        let top = line.last().filter(|_| !line.iter().any(|c| sets(c) || frozen(c)));
        tops.extend(top.filter(|t| !t.is_struct).map(|t| t.name.name.clone()));
    }
    for s in body {
        let StmtKind::Class(c) = &mut s.kind else { continue };
        if tops.contains(&c.name.name) {
            let at = c.name.span;
            let params = ["self", "name", "value"].map(|n| crate::decorate::param(n, None, at)).into();
            let set = call(attr_of(call(name("super", at), vec![], at), SET, at), vec![name("name", at), name("value", at)], at);
            let set = Stmt { kind: StmtKind::Expr(set), span: at };
            Rc::make_mut(c).methods.push(crate::decorate::method(SET, params, None, vec![set], at));
        }
    }
}

fn attr_of(obj: Expr, n: &str, span: Span) -> Expr {
    Expr { kind: ExprKind::Attr { obj: obj.into(), name: ident(n, span), optional: false }, span }
}

/// `[Log(), Plain()]`, which get a common base class from the compiler: where `Log` has `__setattr__`, `t.size = 3` goes
/// through a method of both. `others` is `Plain`, and `sets` are the compiled methods of `Log`.
pub fn plain_sets(other: &mut ClassDef, sets: &BTreeSet<Name>) {
    let at = other.name.span;
    let mut fields = vec![];
    other.methods.iter().for_each(|m| scan::init_fields(&m.body, &mut fields));
    let mut own: BTreeSet<Name> = fields.into_iter().map(|f| f.0).collect();
    own.extend(other.fields.iter().map(|f| f.name.name.clone()).chain(other.consts.iter().map(|c| c.0.name.clone())));
    for n in own {
        let key: Name = hook(SET, &n).into();
        if !sets.contains(&key) || other.methods.iter().any(|m| m.name.name == key) {
            continue;
        }
        let params = ["self", "value"].map(|n| crate::decorate::param(n, None, at)).into();
        let place = attr_of(call(name("object", at), vec![name("self", at)], at), &n, at);
        let set = Stmt { kind: StmtKind::Assign { targets: vec![place], value: name("value", at) }, span: at };
        other.methods.push(crate::decorate::method(&key, params, None, vec![set], at));
    }
}

/// Adds the methods for the names in the program.
pub fn run(l: &mut Loaded, hooks: Vec<Hook>, diags: &mut Vec<Diag>) {
    if hooks.is_empty() {
        return;
    }
    let of_program = l.mods.iter().filter(|m| !m.is_std).flat_map(|m| classes(&m.ast.body));
    let mut names = Names { classes: of_program.map(|c| c.name.name.clone()).collect(), ..Names::default() };
    for m in l.mods.iter().filter(|m| !m.is_std) {
        names.block(&m.ast.body);
    }
    hooks.iter().for_each(|h| names.block(&h.def.body));
    for h in hooks.iter().filter(|h| &*h.def.name.name == SET) {
        asks_for_field(&h.def.body, &h.def.params[1].name.name, diags);
    }
    for m in 0..l.mods.len() {
        if l.mods[m].is_std {
            continue;
        }
        let mut body = std::mem::take(&mut l.mods[m].ast.body);
        let mut new = vec![];
        let shared = lists(body.iter().filter_map(|s| match &s.kind {
            StmtKind::Assign { targets, value } => match &targets[..] {
                [Expr { kind: ExprKind::Name(n), .. }] => Some((n, value)),
                _ => None,
            },
            _ => None,
        }));
        for c in classes(&body) {
            let mut methods = vec![];
            for kind in [GET, SET] {
                let (chain, more) = chain(&body, m, c, kind, &hooks);
                if !chain.is_empty() {
                    let line = line(&body, c);
                    let mut known: HashMap<Name, Vec<Name>> = HashMap::new();
                    for c in line.iter().rev() {
                        let own = c.fields.iter().filter_map(|f| Some((&f.name.name, f.default.as_ref()?)));
                        known.extend(lists(own.chain(c.consts.iter().map(|c| (&c.0.name, &c.2)))).into_iter().map(|(n, v)| (format!(".{n}").into(), v)));
                    }
                    known.extend(shared.iter().map(|(n, v)| (n.clone(), v.clone())));
                    known.retain(|n, _| !names.loose.contains(n));
                    compile(c, kind, &chain, more, &names, &known, &mut methods);
                }
            }
            for f in &mut methods {
                crate::decorate::set_attributes(&mut Rc::make_mut(f).body);
                crate::reflect::body(&body, &c.name.name, &mut Rc::make_mut(f).body);
                crate::star_args::function(f);
            }
            if !methods.is_empty() {
                new.push((c.name.name.clone(), methods));
            }
        }
        for s in &mut body {
            let StmtKind::Class(c) = &mut s.kind else { continue };
            if let Some(i) = new.iter().position(|n| n.0 == c.name.name) {
                Rc::make_mut(c).methods.extend(new.remove(i).1);
            }
        }
        l.mods[m].ast.body = body;
    }
}

fn classes(b: &Block) -> impl Iterator<Item = &Rc<ClassDef>> {
    b.iter().filter_map(|s| match &s.kind {
        StmtKind::Class(c) => Some(c),
        _ => None,
    })
}

/// The methods of this kind that an object of the class has, each before those it reaches with `super()`.
/// They are compiled into the class, whose fields they set. True: the next one is in another module.
fn chain<'h>(body: &Block, m: usize, c: &ClassDef, kind: &str, hooks: &'h [Hook]) -> (Vec<&'h Hook>, bool) {
    let mut out: Vec<&Hook> = vec![];
    let mut elsewhere = false;
    for c in line(body, c) {
        out.extend(hooks.iter().find(|h| h.module == m && h.class == c.name.name && &*h.def.name.name == kind));
        for n in c.bases().filter_map(base_name) {
            elsewhere |= hooks.iter().any(|h| h.module != m && h.class == *n && &*h.def.name.name == kind) && !classes(body).any(|c| c.name.name == *n);
        }
    }
    (out, elsewhere)
}

fn base_name(b: &TypeExpr) -> Option<&Name> {
    match &b.kind {
        TypeExprKind::Name { path, .. } => path.last().map(|n| &n.name),
        _ => None,
    }
}

/// The class and those of the module that it inherits from.
fn line<'b>(body: &'b Block, c: &'b ClassDef) -> Vec<&'b ClassDef> {
    let mut todo = vec![c];
    let mut i = 0;
    while let Some(c) = todo.get(i).copied() {
        i += 1;
        for n in c.bases().filter_map(base_name) {
            if let Some(b) = classes(body).find(|c| c.name.name == *n) {
                if !todo.iter().any(|c| std::ptr::eq(*c, &**b)) {
                    todo.push(b);
                }
            }
        }
    }
    todo
}

/// `LIMITS = {"age": 150}` and `FIELDS = ("x", "y")`: the texts that `in` finds there.
fn lists<'b>(all: impl Iterator<Item = (&'b Name, &'b Expr)>) -> HashMap<Name, Vec<Name>> {
    fn texts(e: &Expr) -> Option<Vec<Name>> {
        let text = |e: &Expr| match &e.kind {
            ExprKind::Str(s) => Some(s.clone()),
            _ => None,
        };
        match &e.kind {
            ExprKind::Tuple(xs) | ExprKind::List(xs) | ExprKind::Set(xs) => xs.iter().map(text).collect(),
            ExprKind::Dict(xs) => xs.iter().map(|x| x.0.as_ref().and_then(text)).collect(),
            ExprKind::Call { callee, args } => match (&callee.kind, &args[..]) {
                (ExprKind::Name(f), [Arg { name: None, value }]) if matches!(&**f, "frozenset" | "set" | "tuple") => texts(value),
                _ => None,
            },
            _ => None,
        }
    }
    all.filter_map(|(n, e)| Some((n.clone(), texts(e)?))).collect()
}

fn compile(c: &ClassDef, kind: &'static str, chain: &[&Hook], more: bool, names: &Names, known: &HashMap<Name, Vec<Name>>, out: &mut Vec<Rc<FuncDef>>) {
    let own = |n: &Name| c.methods.iter().any(|m| m.name.name == *n);
    let list = if kind == GET { &names.read } else { &names.set };
    for n in list.iter().filter(|n| kind == SET || !own(n) && !n.starts_with("__")) {
        for (i, h) in chain.iter().enumerate() {
            let next = if i + 1 < chain.len() { Next::Here(i + 1) } else if more { Next::Above } else { Next::Object };
            let ctx = Ctx { attr: n, key: &h.def.params[1].name.name, next, fixed: rebound(&h.def), known };
            out.push(Rc::new(ctx.method(&h.def, &level(hook(kind, n), i))));
            if kind == GET && names.called.contains(n) && !ctx.fixed {
                out.push(Rc::new(ctx.call(&h.def, &level(hook(CALL, n), i))));
            }
        }
        if kind == GET && names.asked.contains(n) {
            out.push(Rc::new(asked(n, chain[0].def.name.span)));
        }
    }
}

/// The method of the class itself has the plain name.
fn level(name: String, i: usize) -> String {
    match i {
        0 => name,
        _ => format!("{name}@{i}"),
    }
}

/// `if hasattr(self, name): raise ...` in `__setattr__`: whether a field has a value yet is not known.
fn asks_for_field(b: &Block, key: &Name, diags: &mut Vec<Diag>) {
    fn find(e: &Expr, key: &Name, out: &mut Option<Span>) {
        let is = |e: &Expr, n: &str| matches!(&e.kind, ExprKind::Name(x) if &**x == n);
        match &e.kind {
            ExprKind::Call { callee, args } if is(callee, "hasattr") && args.len() == 2 && is(&args[1].value, key) => *out = Some(e.span),
            ExprKind::Compare(a, rest) if is(a, key) => {
                if rest.iter().any(|(_, b)| matches!(&b.kind, ExprKind::Attr { obj, name, .. } if is(obj, "self") && &*name.name == "__dict__")) {
                    *out = Some(e.span);
                }
            }
            _ => {}
        }
        scan::each_child(e, &mut |c| find(c, key, out));
    }
    for s in b {
        let mut at = None;
        scan::stmt_exprs(s).into_iter().for_each(|e| find(e, key, &mut at));
        if let Some(at) = at {
            diags.push(
                Diag::error(
                    at,
                    "an object of WeaR has all its fields from the beginning: this cannot tell whether one was set before",
                    "objek di WeaR sudah punya semua atributnya sejak awal: ini tidak bisa tahu apakah sebuah atribut pernah diisi",
                )
                .help(
                    "keep a field such as `self._ready` that `__init__` sets at its end, or use `@dataclass(frozen=True)`",
                    "simpan atribut seperti `self._ready` yang diisi `__init__` di akhirnya, atau pakai `@dataclass(frozen=True)`",
                ),
            );
        }
        scan::child_blocks(s).into_iter().for_each(|b| asks_for_field(b, key, diags));
    }
}

/// Names of attributes in the program.
#[derive(Default)]
struct Names {
    read: BTreeSet<Name>,
    set: BTreeSet<Name>,
    asked: BTreeSet<Name>,
    called: BTreeSet<Name>,
    /// Variables, and fields with a point, that may change what they hold: they stand somewhere else
    /// than in `x in xs`, `xs[i]`, `for x in xs` and `xs.items()`.
    loose: BTreeSet<Name>,
    stored: BTreeSet<Name>,
    classes: BTreeSet<Name>,
}

impl Names {
    fn block(&mut self, b: &Block) {
        for s in b {
            match &s.kind {
                StmtKind::Func(f) => self.function(f),
                StmtKind::Class(c) => {
                    c.methods.iter().for_each(|m| self.function(m));
                    c.fields.iter().filter_map(|f| f.default.as_ref()).chain(c.consts.iter().map(|c| &c.2)).for_each(|e| self.expr(e));
                }
                StmtKind::Assign { targets, value } => {
                    for t in targets {
                        self.target(t);
                        match &t.kind {
                            // The names themselves are no use of them.
                            ExprKind::Name(n) if !self.stored.insert(n.clone()) => self.loosen(t),
                            ExprKind::Name(_) => {}
                            _ => self.expr(t),
                        }
                    }
                    self.expr(value);
                    continue;
                }
                StmtKind::AugAssign { target, .. } | StmtKind::Decl { target, .. } | StmtKind::For { target, .. } => {
                    let mut bound = vec![];
                    scan::target_names(target, &mut bound);
                    self.loose.extend(bound.into_iter().map(|n| n.0));
                    self.target(target);
                }
                _ => {}
            }
            scan::stmt_exprs(s).into_iter().for_each(|e| self.expr(e));
            scan::child_blocks(s).into_iter().for_each(|b| self.block(b));
        }
    }

    fn function(&mut self, f: &FuncDef) {
        self.loose.extend(f.params.iter().map(|p| p.name.name.clone()));
        self.block(&f.body);
    }

    fn target(&mut self, t: &Expr) {
        match &t.kind {
            ExprKind::Attr { obj, name, .. } => {
                // `Shape.count += 1` changes the class and asks no method.
                if !matches!(&obj.kind, ExprKind::Name(n) if &**n == "cls" || self.classes.contains(n)) {
                    self.set.insert(name.name.clone());
                }
                self.loosen(t);
            }
            ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } => self.loosen(obj),
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| self.target(t)),
            ExprKind::Star(t) => self.target(t),
            _ => {}
        }
    }

    fn loosen(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(n) => drop(self.loose.insert(n.clone())),
            ExprKind::Attr { name, .. } => drop(self.loose.insert(format!(".{}", name.name).into())),
            _ => {}
        }
    }

    /// An expression whose value may be kept or changed.
    fn expr(&mut self, e: &Expr) {
        self.loosen(e);
        self.only_read(e);
    }

    fn only_read(&mut self, e: &Expr) {
        const READS: [&str; 6] = ["items", "keys", "values", "get", "index", "count"];
        match &e.kind {
            ExprKind::Compare(a, rest) if matches!(rest[0].0, CmpOp::In | CmpOp::NotIn) => {
                self.expr(a);
                return rest.iter().for_each(|r| self.only_read(&r.1));
            }
            ExprKind::Index { obj, index } => {
                self.only_read(obj);
                return self.expr(index);
            }
            ExprKind::Attr { obj, name, .. } => {
                self.read.insert(name.name.clone());
                return if READS.contains(&&*name.name) { self.only_read(obj) } else { self.expr(obj) };
            }
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => self.block(b),
            ExprKind::Call { callee, args } => {
                if let ExprKind::Attr { name, .. } = &callee.kind {
                    self.called.insert(name.name.clone());
                }
                if let (ExprKind::Name(f), Some(Arg { value: Expr { kind: ExprKind::Str(n), .. }, .. })) = (&callee.kind, args.get(1)) {
                    match &**f {
                        "getattr" => drop(self.read.insert(n.clone())),
                        "hasattr" | crate::reflect::HAS => {
                            self.read.insert(n.clone());
                            self.asked.insert(n.clone());
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        scan::each_child(e, &mut |c| self.expr(c));
    }
}

/// The parameter gets another value in the method, or something else in it has its name.
fn rebound(f: &FuncDef) -> bool {
    let key = &f.params[1].name.name;
    fn expr(e: &Expr, key: &Name) -> bool {
        let hit = |t: &Expr| {
            let mut names = vec![];
            scan::target_names(t, &mut names);
            names.iter().any(|n| n.0 == *key)
        };
        let clauses = match &e.kind {
            ExprKind::ListComp { clauses, .. } | ExprKind::SetComp { clauses, .. } | ExprKind::DictComp { clauses, .. } | ExprKind::GenExp { clauses, .. } => &clauses[..],
            _ => &[],
        };
        let mut found = match &e.kind {
            ExprKind::Lambda { params, body } => {
                params.iter().any(|p| p.name.name == *key) || matches!(body, LambdaBody::Block(b) if block(b, key))
            }
            ExprKind::Walrus { name, .. } => name.name == *key,
            _ => clauses.iter().any(|c| matches!(c, CompClause::For { target, .. } if hit(target))),
        };
        scan::each_child(e, &mut |c| found |= expr(c, key));
        found
    }
    fn block(b: &Block, key: &Name) -> bool {
        b.iter().any(|s| {
            let here = match &s.kind {
                StmtKind::Func(f) => f.name.name == *key || f.params.iter().any(|p| p.name.name == *key) || block(&f.body, key),
                StmtKind::Match { .. } | StmtKind::Class(_) => true,
                StmtKind::Try { handlers, .. } => handlers.iter().any(|h| h.name.as_ref().is_some_and(|n| n.name == *key)),
                _ => false,
            };
            here || scan::stmt_exprs(s).into_iter().any(|e| expr(e, key)) || scan::child_blocks(s).into_iter().any(|b| block(b, key))
        })
    }
    block(&f.body, key) || scan::plain_locals(&f.body, &[], false).contains_key(key)
}

/// `hasattr(x, "n")`: the method gives a value. For [`ANY`] the name is a parameter.
fn asked(n: &str, span: Span) -> FuncDef {
    let key = (n == ANY).then_some("name");
    let of: Name = if key.is_some() { GET.into() } else { hook(GET, n).into() };
    let get = call(attr("self", &ident(of, span), span), key.iter().map(|k| name(k, span)).collect(), span);
    let give = |b: bool| Stmt { kind: StmtKind::Return(Some(Expr { kind: ExprKind::Bool(b), span })), span };
    let handler = Handler {
        types: vec![crate::decorate::named_type("AttributeError", span)],
        name: None,
        body: vec![give(false)],
        span,
    };
    let body = vec![Stmt { kind: StmtKind::Expr(get), span }];
    let test = Stmt { kind: StmtKind::Try { body, handlers: vec![handler], orelse: None, finally: None }, span };
    let params = std::iter::once("self").chain(key).map(|p| crate::decorate::param(p, None, span)).collect();
    let m = crate::decorate::method(&hook(HAS, n), params, Some("bool"), vec![test, give(true)], span);
    (*m).clone()
}

/// What `super()` finds.
#[derive(Clone, Copy)]
enum Next {
    /// Another method that is compiled into this class
    Here(usize),
    /// One in another module
    Above,
    Object,
}

struct Ctx<'n> {
    attr: &'n Name,
    /// The parameter for the name
    key: &'n Name,
    next: Next,
    /// The parameter is a variable like any other.
    fixed: bool,
    known: &'n HashMap<Name, Vec<Name>>,
}

impl Ctx<'_> {
    fn method(&self, f: &FuncDef, to: &str) -> FuncDef {
        let mut out = f.clone();
        out.name.name = to.into();
        out.span = out.name.span;
        out.params.remove(1);
        if self.fixed {
            let span = out.name.span;
            let mut args = vec![Expr { kind: ExprKind::Str(self.attr.clone()), span }];
            args.extend(out.params.iter().skip(1).map(|p| name(&p.name.name, span)));
            let run = call(attr("self", &f.name, span), args, span);
            out.body = vec![Stmt { kind: if out.params.len() == 1 { StmtKind::Return(Some(run)) } else { StmtKind::Expr(run) }, span }];
            return out;
        }
        self.block(&mut out.body);
        no_names(&mut out.body);
        out
    }

    /// The method that also calls what it finds.
    fn call(&self, f: &FuncDef, to: &str) -> FuncDef {
        let mut out = f.clone();
        out.name.name = to.into();
        out.span = out.name.span;
        out.params.remove(1);
        self.block(&mut out.body);
        out.ret = None;
        let span = out.name.span;
        let mut c = Calls { args: "__args".into(), rest: "__named".into(), wrapper: None };
        // `def wrapper(*args, **kwargs): ...`, which is returned, is a part of the method.
        let all = |f: &FuncDef| matches!(&f.params[..], [a, b] if a.star && b.rest);
        fn local(b: &Block, all: &dyn Fn(&FuncDef) -> bool) -> Option<Rc<FuncDef>> {
            b.iter().find_map(|s| match &s.kind {
                StmtKind::Func(f) if all(f) => Some(f.clone()),
                _ => scan::child_blocks(s).into_iter().find_map(|b| local(b, all)),
            })
        }
        inline(&mut out.body, &mut HashMap::new());
        if let Some(w) = local(&out.body, &all) {
            (c.args, c.rest) = (w.params[0].name.name.clone(), w.params[1].name.name.clone());
            c.wrapper = Some(w);
        }
        c.block(&mut out.body);
        let param = |n: &Name| crate::decorate::param(n.clone(), None, span);
        out.params.push(Param { star: true, ..param(&c.args) });
        out.params.push(Param { rest: true, named: true, ..param(&c.rest) });
        out
    }

    fn block(&self, b: &mut Block) {
        let mut out = vec![];
        for mut s in std::mem::take(b) {
            if let StmtKind::Func(f) = &mut s.kind {
                self.block(&mut Rc::make_mut(f).body);
            }
            exprs_mut(&mut s, &mut |e| self.expr(e));
            blocks_mut(&mut s, &mut |b| self.block(b));
            decide(s, &mut out);
            if matches!(out.last().map(|s| &s.kind), Some(StmtKind::Return(_) | StmtKind::Raise(..))) {
                break;
            }
        }
        if out.is_empty() {
            out.push(Stmt { kind: StmtKind::Pass, span: Span::default() });
        }
        *b = out;
    }

    fn expr(&self, e: &mut Expr) {
        if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &mut e.kind {
            self.block(Rc::make_mut(b));
        }
        parts_mut(e, &mut |x| self.expr(x));
        if matches!(&e.kind, ExprKind::Name(x) if x == self.key) {
            e.kind = ExprKind::Str(self.attr.clone());
        }
        self.above(e);
        own_dict(e);
        get(e);
        self.within(e);
        fold(e);
    }

    /// `"age" in self.limits`
    fn within(&self, e: &mut Expr) {
        let ExprKind::Compare(a, rest) = &e.kind else { return };
        let (ExprKind::Str(a), [(op @ (CmpOp::In | CmpOp::NotIn), b)]) = (&a.kind, &rest[..]) else { return };
        let key: Name = match &b.kind {
            ExprKind::Name(n) => n.clone(),
            ExprKind::Attr { name, .. } => format!(".{}", name.name).into(),
            _ => return,
        };
        if let Some(all) = self.known.get(&key) {
            e.kind = ExprKind::Bool(all.contains(a) == (*op == CmpOp::In));
        }
    }

    /// `super().__setattr__("x", v)` with a class above that has the method
    fn above(&self, e: &mut Expr) {
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        let ExprKind::Attr { obj, name: m, .. } = &mut callee.kind else { return };
        let above = matches!(&obj.kind, ExprKind::Call { callee, args } if args.is_empty() && matches!(&callee.kind, ExprKind::Name(n) if &**n == "super"));
        let (Some(Arg { name: None, value: Expr { kind: ExprKind::Str(n), .. } }), GET | SET) = (args.first(), &*m.name) else { return };
        let to = match self.next {
            _ if is_self(obj) => 0,
            Next::Here(i) if above => i,
            Next::Above if above => 0,
            _ => return,
        };
        m.name = level(hook(&m.name, n), to).into();
        args.remove(0);
        if to > 0 {
            **obj = name("self", obj.span);
        }
    }
}

fn is_self(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Name(n) if &**n == "self")
}

/// `self.__dict__["x"]` is the field itself.
fn own_dict(e: &mut Expr) {
    let span = e.span;
    let ExprKind::Index { obj, index } = &mut e.kind else { return };
    let ExprKind::Attr { obj, name: m, .. } = &obj.kind else { return };
    if let (true, "__dict__", ExprKind::Str(n)) = (is_self(obj), &*m.name, &index.kind) {
        let me = call(name("object", span), vec![name("self", span)], span);
        e.kind = ExprKind::Attr { obj: Box::new(me), name: ident(n.clone(), index.span), optional: false };
    }
}

/// The same everywhere in a module.
pub fn own_dicts(b: &mut Block) {
    for s in b {
        match &mut s.kind {
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| own_dicts(&mut Rc::make_mut(m).body)),
            StmtKind::Func(f) => own_dicts(&mut Rc::make_mut(f).body),
            _ => {}
        }
        exprs_mut(s, &mut |e| crate::decorate::rewrite_expr(e, &mut own_dict));
        blocks_mut(s, &mut own_dicts);
    }
}

/// `getattr(x, "name")` is `x.name`.
fn get(e: &mut Expr) {
    let ExprKind::Call { callee, args } = &mut e.kind else { return };
    if let (ExprKind::Name(f), [Arg { name: None, value: obj }, Arg { name: None, value: Expr { kind: ExprKind::Str(n), span } }]) = (&callee.kind, &args[..]) {
        if &**f == "getattr" {
            e.kind = ExprKind::Attr { obj: Box::new(obj.clone()), name: ident(n.clone(), *span), optional: false };
        }
    }
}

/// `def wrapper(*args, **kwargs)`: nobody can give names to a function value.
fn no_names(b: &mut Block) {
    for s in b {
        if let StmtKind::Func(f) = &mut s.kind {
            let f = Rc::make_mut(f);
            no_names(&mut f.body);
            let rest = f.params.iter().any(|p| p.star).then(|| f.params.pop_if(|p| p.rest)).flatten();
            if let Some(p) = rest {
                let empty = p.default.map(|d| d.kind).unwrap_or(ExprKind::None);
                crate::decorate::rewrite(&mut f.body, &mut |e| match &mut e.kind {
                    ExprKind::Call { args, .. } => args.retain(|a| !is_rest(a, &p.name.name)),
                    ExprKind::Name(n) if *n == p.name.name => e.kind = empty.clone(),
                    _ => {}
                });
            }
        }
        blocks_mut(s, &mut no_names);
    }
}

fn is_rest(a: &Arg, n: &Name) -> bool {
    a.name.as_ref().is_some_and(|k| &*k.name == "**") && matches!(&a.value.kind, ExprKind::Name(x) if x == n)
}

/// `found = self._target.start` and `found(1)`: a method keeps its parameters if it is named where it is called.
fn inline(b: &mut Block, values: &mut HashMap<Name, Expr>) {
    let mut out = vec![];
    for mut s in std::mem::take(b) {
        let mut put = |e: &mut Expr| {
            crate::decorate::rewrite_expr(e, &mut |e| {
                if let ExprKind::Name(n) = &e.kind {
                    if let Some(v) = values.get(n) {
                        *e = v.clone();
                    }
                }
            })
        };
        if let StmtKind::Assign { targets, value } = &mut s.kind {
            put(value);
            if let ([Expr { kind: ExprKind::Name(n), .. }], ExprKind::Attr { obj, .. }) = (&targets[..], &value.kind) {
                if plain(obj) {
                    values.insert(n.clone(), value.clone());
                    continue;
                }
            }
        }
        exprs_mut(&mut s, &mut put);
        if let StmtKind::Func(f) = &mut s.kind {
            inline(&mut Rc::make_mut(f).body, values);
        }
        blocks_mut(&mut s, &mut |b| inline(b, values));
        out.push(s);
    }
    *b = out;
}

/// `self._target.engine`
fn plain(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Attr { obj, .. } => plain(obj),
        ExprKind::Name(_) => true,
        _ => false,
    }
}

/// Calls what the method returns.
struct Calls {
    args: Name,
    rest: Name,
    wrapper: Option<Rc<FuncDef>>,
}

impl Calls {
    fn block(&self, b: &mut Block) {
        let mut out = vec![];
        for mut s in std::mem::take(b) {
            blocks_mut(&mut s, &mut |b| self.block(b));
            match &mut s.kind {
                StmtKind::Func(f) if self.wrapper.as_ref().is_some_and(|w| w.name.name == f.name.name) => continue,
                StmtKind::Return(Some(e)) => match (&e.kind, &self.wrapper) {
                    (ExprKind::Name(n), Some(w)) if *n == w.name.name => {
                        out.extend(w.body.iter().cloned());
                        continue;
                    }
                    _ => self.add(e),
                },
                _ => {}
            }
            out.push(s);
        }
        *b = out;
    }

    fn add(&self, e: &mut Expr) {
        let span = e.span;
        let more = [
            Arg { name: None, value: Expr { kind: ExprKind::Star(name(&self.args, span).into()), span } },
            Arg { name: Some(ident("**", span)), value: name(&self.rest, span) },
        ];
        // `return super().__getattr__(name)`
        if let ExprKind::Call { callee, args } = &mut e.kind {
            if let ExprKind::Attr { name: m, .. } = &mut callee.kind {
                if let Some(n) = m.name.strip_prefix(GET).filter(|n| n.starts_with(' ')) {
                    m.name = format!("{CALL}{n}").into();
                    args.extend(more);
                    return;
                }
            }
        }
        let f = std::mem::replace(&mut e.kind, ExprKind::None);
        e.kind = ExprKind::Call { callee: Box::new(Expr { kind: f, span }), args: more.into() };
    }
}

/// An `if` whose test is known leaves one of its blocks.
fn decide(s: Stmt, out: &mut Block) {
    let StmtKind::If { branches, mut orelse } = s.kind else { return out.push(s) };
    let mut left = vec![];
    for (cond, body) in branches {
        match cond.kind {
            ExprKind::Bool(false) => {}
            ExprKind::Bool(true) => {
                orelse = Some(body);
                break;
            }
            _ => left.push((cond, body)),
        }
    }
    if left.is_empty() {
        out.extend(orelse.into_iter().flatten().filter(|s| !matches!(s.kind, StmtKind::Pass)));
    } else {
        out.push(Stmt { kind: StmtKind::If { branches: left, orelse }, span: s.span });
    }
}

/// Texts and tests of texts that are known.
fn fold(e: &mut Expr) {
    let text = |e: &Expr| match &e.kind {
        ExprKind::Str(s) => Some(s.clone()),
        _ => None,
    };
    let known = |e: &Expr| match e.kind {
        ExprKind::Bool(b) => Some(b),
        _ => None,
    };
    let int = |e: &Expr| match e.kind {
        ExprKind::Int(i) => Some(i),
        _ => None,
    };
    let new = match &mut e.kind {
        ExprKind::Binary(BinOp::Add, a, b) => match (text(a), text(b)) {
            (Some(a), Some(b)) => ExprKind::Str(format!("{a}{b}").into()),
            _ => return,
        },
        ExprKind::FString(parts) => {
            let part = |p: &FPart| match p {
                FPart::Lit(s) => Some(s.clone()),
                FPart::Expr { expr, spec: None } => text(expr),
                _ => None,
            };
            match parts.iter().map(part).collect::<Option<Vec<Name>>>() {
                Some(all) => ExprKind::Str(all.concat().into()),
                None => return,
            }
        }
        ExprKind::Index { obj, index } => match (text(obj), &index.kind) {
            (Some(s), ExprKind::Int(i)) => match s.chars().nth(*i as usize) {
                Some(c) => ExprKind::Str(c.to_string().into()),
                None => return,
            },
            _ => return,
        },
        ExprKind::Slice { obj, lo, hi: None, step: None } => match (text(obj), lo.as_ref().map(|l| &l.kind)) {
            (Some(s), Some(ExprKind::Int(i))) => ExprKind::Str(s.chars().skip(*i as usize).collect::<String>().into()),
            _ => return,
        },
        ExprKind::Compare(a, rest) if int(a).is_some() => match (int(a), &rest[..]) {
            (Some(a), [(op, b)]) => match (op, int(b)) {
                (CmpOp::Eq, Some(b)) => ExprKind::Bool(a == b),
                (CmpOp::Ne, Some(b)) => ExprKind::Bool(a != b),
                (CmpOp::Lt, Some(b)) => ExprKind::Bool(a < b),
                (CmpOp::Le, Some(b)) => ExprKind::Bool(a <= b),
                (CmpOp::Gt, Some(b)) => ExprKind::Bool(a > b),
                (CmpOp::Ge, Some(b)) => ExprKind::Bool(a >= b),
                _ => return,
            },
            _ => return,
        },
        ExprKind::Compare(a, rest) => {
            let ([(op, b)], Some(a)) = (&rest[..], text(a)) else { return };
            let within = match &b.kind {
                ExprKind::Tuple(xs) | ExprKind::List(xs) | ExprKind::Set(xs) => xs.iter().map(text).collect::<Option<Vec<_>>>().map(|xs| xs.contains(&a)),
                _ => text(b).map(|b| b.contains(&*a)),
            };
            match (op, text(b), within) {
                (CmpOp::Eq, Some(b), _) => ExprKind::Bool(a == b),
                (CmpOp::Ne, Some(b), _) => ExprKind::Bool(a != b),
                (CmpOp::In, _, Some(is)) => ExprKind::Bool(is),
                (CmpOp::NotIn, _, Some(is)) => ExprKind::Bool(!is),
                _ => return,
            }
        }
        ExprKind::Not(x) => match known(x) {
            Some(b) => ExprKind::Bool(!b),
            None => return,
        },
        ExprKind::And(a, b) => match known(a) {
            Some(false) => ExprKind::Bool(false),
            Some(true) => std::mem::replace(&mut b.kind, ExprKind::None),
            None => return,
        },
        ExprKind::Or(a, b) => match known(a) {
            Some(true) => ExprKind::Bool(true),
            Some(false) => std::mem::replace(&mut b.kind, ExprKind::None),
            None => return,
        },
        ExprKind::Cond { cond, then, other } => match known(cond) {
            Some(b) => std::mem::replace(if b { &mut then.kind } else { &mut other.kind }, ExprKind::None),
            None => return,
        },
        ExprKind::Call { callee, args } => {
            if let (ExprKind::Name(f), [Arg { name: None, value }]) = (&callee.kind, &args[..]) {
                if let (true, Some(s)) = (&**f == "len", text(value)) {
                    e.kind = ExprKind::Int(s.chars().count() as u64);
                }
                return;
            }
            let ExprKind::Attr { obj, name, .. } = &callee.kind else { return };
            let (Some(s), true) = (text(obj), args.iter().all(|a| a.name.is_none())) else { return };
            let arg = args.first().and_then(|a| text(&a.value));
            match (&*name.name, args.len(), arg) {
                ("startswith", 1, Some(a)) => ExprKind::Bool(s.starts_with(&*a)),
                ("endswith", 1, Some(a)) => ExprKind::Bool(s.ends_with(&*a)),
                ("removeprefix", 1, Some(a)) => ExprKind::Str(s.strip_prefix(&*a).unwrap_or(&s).into()),
                ("removesuffix", 1, Some(a)) => ExprKind::Str(s.strip_suffix(&*a).unwrap_or(&s).into()),
                ("lower", 0, _) => ExprKind::Str(s.to_lowercase().into()),
                ("upper", 0, _) => ExprKind::Str(s.to_uppercase().into()),
                _ => return,
            }
        }
        _ => return,
    };
    e.kind = new;
}

