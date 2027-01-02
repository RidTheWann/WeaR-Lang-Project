//! Default values are made once, when the `def` runs, as in Python:
//!
//! ```text
//! def fib(n, memo={}): ... memo[n] = r         memo.fib = {}
//!                                              def fib(n, memo=memo.fib): ...
//! def item(name, id=next_id()): ...      =>    id.item = next_id()
//!                                              def item(name, id=id.item): ...
//! ```
//!
//! That is for defaults that somebody can tell apart: calls, variables that change, and a list, set or dict that the
//! function changes or gives away. Literals and other values that stay the same are evaluated at each call, which costs
//! nothing and leaves their type to the call.
//!
//! In a function inside another one, `def add(x, i=i)` with a variable of the outer one is the work of
//! `check/stmts.rs::local_defaults`.
//!
//! The same for `class Row(NamedTuple): cells: list[int] = []` and `namedtuple("Row", "cells", defaults=[[]])`.

use crate::decorate::{attr, blocks_mut, ident, name, rewrite_expr, stmt};
use crate::scan::{self, each_child, Name};
use std::cell::RefCell;
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::marks::{Mark, Marks};
use wear_syntax::source::Span;

/// Methods that change a list, set, dict or deque.
const CHANGES: &[&str] = &[
    "append", "extend", "insert", "remove", "pop", "clear", "sort", "reverse", "update", "setdefault", "popitem", "add", "discard", "appendleft", "popleft",
    "extendleft", "tambah", "hapus",
];

/// Methods that keep their argument.
const KEEPS: &[&str] = &["append", "insert", "add", "setdefault", "appendleft", "put", "tambah", "__init__"];

/// Functions whose result for a literal is always the same value: `float("inf")`.
const PLAIN: &[&str] = &["float", "int", "str", "bool", "abs", "len", "min", "max", "round", "frozenset", "Decimal", "Fraction", "pecahan", "bulat", "teks"];

/// Stands between the names of the parameter and the function in the name of such a variable.
const OF: &str = ".of.";

pub fn module(b: &mut Block) {
    // Nothing else has a value to keep.
    if !Marks::of(b).has(Mark::DEFAULT) {
        return;
    }
    let mut defs = Defs::default();
    defs.block(b, false);
    let top = RefCell::new(vec![]);
    let mut early = HashSet::default();
    for s in std::mem::take(b) {
        let own = match &s.kind {
            StmtKind::Func(f) => Some(&f.name.name),
            StmtKind::Class(c) => Some(&c.name.name),
            _ => None,
        };
        if own.is_none_or(|n| !early.contains(n) || defs.times.get(n).is_some_and(|n| *n > 1)) {
            calls(&s, &mut early);
            let mut one = vec![s];
            block(&mut one, &Around { defs: &defs, top: &top, locals: None, class: None, calls: vec![] });
            b.append(&mut one);
        } else {
            b.push(s);
        }
    }
    b.splice(0..0, top.into_inner());
}

/// `lambda x, y=k: x + y` that has become a function of the module: its default value gets a variable in front of it.
pub fn keep(p: &mut Param, func: &str, before: &mut Block) {
    let Some(d) = p.default.as_mut().filter(|d| !is_constant(d)) else { return };
    let at = d.span;
    let n = name(&format!("{}{OF}{func}", p.name.name), at);
    let value = Some(std::mem::replace(d, n.clone()));
    before.push(stmt(StmtKind::Decl { kind: DeclKind::Var, target: n, ty: p.ty.clone(), value }, at));
}

fn is_constant(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None => true,
        ExprKind::Unary(_, x) => is_constant(x),
        ExprKind::Tuple(xs) => xs.iter().all(is_constant),
        ExprKind::Name(n) => default_of(n).is_some(),
        _ => false,
    }
}

/// The names of the functions that the top-level statement calls itself. `main()` above `def main(n=size())` is no
/// Python, but runs here; the defaults do not exist at that point, so they are evaluated by the call.
fn calls(s: &Stmt, out: &mut HashSet<Name>) {
    fn expr(e: &Expr, out: &mut HashSet<Name>) {
        match &e.kind {
            ExprKind::Lambda { .. } => return,
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Name(n) = &callee.kind {
                    out.insert(n.clone());
                }
            }
            _ => {}
        }
        each_child(e, &mut |c| expr(c, out));
    }
    if !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) {
        scan::stmt_exprs(s).for_each(|e| expr(e, out));
        scan::child_blocks(s).flatten().for_each(|s| calls(s, out));
    }
}

/// The parameter and the function of a variable that holds a default value.
pub fn default_of(name: &str) -> Option<(&str, &str)> {
    name.split_once(OF)
}

/// What the module has.
#[derive(Default)]
struct Defs {
    /// Functions, and the `__init__` of classes, under the name of the function or class.
    funcs: HashMap<Name, Rc<FuncDef>>,
    /// How many functions or classes have the name.
    times: HashMap<Name, u32>,
    methods: HashMap<Name, Vec<Rc<FuncDef>>>,
    /// Variables with the number of their assignments; one in a loop counts as several.
    writes: HashMap<Name, u32>,
    /// Names of assigned attributes.
    attrs: HashSet<Name>,
}

/// Where a function stands.
struct Around<'d> {
    defs: &'d Defs,
    /// What has to stand at the top level of the file.
    top: &'d RefCell<Block>,
    /// Variables of the functions around it, none at the top level.
    locals: Option<HashSet<Name>>,
    /// Name of the class, and the names of its body.
    class: Option<(Name, Vec<Name>)>,
    /// Where the body of the class calls functions for the values of its variables.
    calls: Vec<Span>,
}

impl Defs {
    fn block(&mut self, b: &Block, in_loop: bool) {
        for s in b {
            let mut found = vec![];
            let mut times = 1 + u32::from(in_loop);
            match &s.kind {
                StmtKind::Func(f) => {
                    *self.times.entry(f.name.name.clone()).or_insert(0) += 1;
                    self.funcs.insert(f.name.name.clone(), f.clone());
                    self.block(&f.body, false);
                }
                StmtKind::Class(c) => {
                    *self.times.entry(c.name.name.clone()).or_insert(0) += 1;
                    for m in &c.methods {
                        if &*m.name.name == "__init__" {
                            self.funcs.insert(c.name.name.clone(), m.clone());
                        }
                        self.methods.entry(m.name.name.clone()).or_default().push(m.clone());
                        self.block(&m.body, false);
                    }
                }
                StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| self.target(t, &mut found)),
                StmtKind::Decl { target, .. } => self.target(target, &mut found),
                StmtKind::AugAssign { target, .. } | StmtKind::For { target, .. } | StmtKind::Del(target) => {
                    times = 2;
                    self.target(target, &mut found);
                }
                _ => {}
            }
            scan::stmt_exprs(s).for_each(|e| scan::walrus_names(e, &mut found));
            for (n, _) in found {
                *self.writes.entry(n).or_insert(0) += times;
            }
            let is_loop = in_loop || matches!(s.kind, StmtKind::For { .. } | StmtKind::While { .. });
            scan::child_blocks(s).for_each(|b| self.block(b, is_loop));
        }
    }

    fn target(&mut self, t: &Expr, found: &mut Vec<(Name, wear_syntax::source::Span)>) {
        scan::target_names(t, found);
        match &t.kind {
            ExprKind::Attr { name, .. } => drop(self.attrs.insert(name.name.clone())),
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| self.target(t, &mut vec![])),
            _ => {}
        }
    }

    /// The value is the same whenever it is evaluated.
    fn steady(&self, e: &Expr) -> bool {
        let literal = |a: &Arg| {
            fn plain(e: &Expr) -> bool {
                match &e.kind {
                    ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None => true,
                    ExprKind::Unary(_, x) => plain(x),
                    _ => false,
                }
            }
            plain(&a.value)
        };
        match &e.kind {
            ExprKind::Lambda { .. } => true,
            ExprKind::Name(n) => self.writes.get(n).is_none_or(|n| *n < 2),
            ExprKind::Attr { obj, name, .. } => {
                // `Color.RED`, `math.pi`, not the field of an object.
                let owner = matches!(&obj.kind, ExprKind::Name(n) if !self.writes.contains_key(n)) || matches!(obj.kind, ExprKind::Attr { .. });
                owner && !self.attrs.contains(&name.name) && self.steady(obj)
            }
            ExprKind::Call { callee, args } => {
                args.iter().all(literal)
                    && matches!(&callee.kind, ExprKind::Name(n) if PLAIN.contains(&&**n) && !self.funcs.contains_key(n) && !self.writes.contains_key(n))
            }
            ExprKind::Index { .. } | ExprKind::Slice { .. } | ExprKind::Walrus { .. } | ExprKind::Await(_) => false,
            ExprKind::ListComp { .. } | ExprKind::SetComp { .. } | ExprKind::DictComp { .. } | ExprKind::GenExp { .. } => false,
            _ => {
                let mut all = true;
                each_child(e, &mut |x| all &= self.steady(x));
                all
            }
        }
    }

    /// The function changes the value of its parameter `p`, or puts it where others can.
    fn lasts(&self, f: &FuncDef, p: &Param, depth: u32) -> bool {
        let (full, deep) = (!p.default.as_ref().is_some_and(is_empty), p.default.as_ref().is_some_and(is_deep));
        let mut u = Use { defs: self, name: &p.name.name, full, deep, depth, changed: false, replaced: false };
        u.block(&f.body);
        u.changed && !u.replaced
    }
}

fn block(b: &mut Block, around: &Around) {
    for mut s in std::mem::take(b) {
        let span = s.span;
        let (mut kept, mut behind) = (vec![], vec![]);
        match &mut s.kind {
            StmtKind::Func(f) => func(f, around, &mut kept, &mut behind),
            StmtKind::Class(c) => {
                let c = Rc::make_mut(c);
                let known = c.fields.iter().map(|f| &f.name).chain(c.consts.iter().map(|c| &c.0)).map(|n| n.name.clone()).collect();
                let locals = around.locals.clone();
                let calls = c.fields.iter().filter_map(|f| f.default.as_ref()).chain(c.consts.iter().map(|c| &c.2)).filter(|d| has_call(d) && !around.defs.steady(d)).map(|d| d.span).collect();
                let around = Around { locals, class: Some((c.name.name.clone(), known)), calls, ..*around };
                let open = !c.generics.is_empty();
                for m in &mut c.methods {
                    // `Stack[T]`: every `T` would need a default of its own.
                    if open || around.locals.is_some() && !m.params.iter().any(|p| p.default.as_ref().is_some_and(is_new)) {
                        body(m, &around);
                    } else {
                        func(m, &around, &mut kept, &mut behind);
                    }
                }
                fields(c, &mut kept);
                if around.locals.is_some() {
                    kept = kept.into_iter().flat_map(|d| of_module(d, span, &mut around.top.borrow_mut())).collect();
                }
            }
            _ => blocks_mut(&mut s, &mut |b| block(b, around)),
        }
        b.extend(kept.into_iter().map(|d| stmt(d, span)));
        b.push(s);
        b.extend(behind.into_iter().map(|d| stmt(d, span)));
    }
}

/// A class in a function moves to the top level of the file, see `nested.rs`, and so do its defaults. Each call of
/// the function makes new ones: `global memo.of.Fib.run` and `memo.of.Fib.run = {}`.
fn of_module(d: StmtKind, span: Span, top: &mut Block) -> Vec<StmtKind> {
    fn simple(e: &Expr) -> bool {
        let mut all = !matches!(e.kind, ExprKind::Name(_));
        match &e.kind {
            ExprKind::Call { args, .. } => all &= args.iter().all(|a| simple(&a.value)),
            _ => each_child(e, &mut |x| all &= simple(x)),
        }
        all
    }
    let StmtKind::Decl { target, value: Some(value), .. } = &d else { return vec![d] };
    let ExprKind::Name(n) = &target.kind else { return vec![d] };
    if !simple(value) {
        return vec![d];
    }
    let global = StmtKind::Global(vec![Ident { name: n.clone(), span: target.span }]);
    let fill = StmtKind::Assign { targets: vec![target.clone()], value: value.clone() };
    top.push(stmt(d, span));
    vec![global, fill]
}

/// A `NamedTuple` has one default for all its tuples; a dataclass refuses such a default.
fn fields(c: &mut ClassDef, kept: &mut Vec<StmtKind>) {
    let base = |b: &TypeExpr| matches!(&b.kind, TypeExprKind::Name { path, .. } if path.last().is_some_and(|p| &*p.name == "NamedTuple"));
    if !c.bases().any(base) {
        return;
    }
    for f in &mut c.fields {
        let Some(value) = f.default.take_if(|d| is_new(d)) else { continue };
        let own = name(&format!("{}{OF}{}", f.name.name, c.name.name), value.span);
        f.default = Some(own.clone());
        // The fields of `namedtuple("Row", "id cells")` have types of their own.
        let ty = f.ty.clone().filter(|_| c.generics.is_empty());
        kept.push(StmtKind::Decl { kind: DeclKind::Var, target: own, ty, value: Some(value) });
    }
}

/// `behind`: defaults that use a variable of the class, which exists behind the class.
fn func(f: &mut Rc<FuncDef>, around: &Around, kept: &mut Vec<StmtKind>, behind: &mut Vec<StmtKind>) {
    let of_class = |d: &Expr| around.class.as_ref().is_some_and(|c| c.1.iter().any(|n| scan::mentions(d, n)));
    let changed = |d: &Expr| around.class.as_ref().is_some_and(|c| c.1.iter().any(|n| around.defs.attrs.contains(n) && scan::mentions(d, n)));
    let once = |p: &Param| {
        let Some(d) = &p.default else { return false };
        if around.locals.as_ref().is_some_and(|l| of_class(d) || l.iter().any(|n| scan::mentions(d, n))) {
            return false;
        }
        if changed(d) {
            return true;
        }
        if is_new(d) && around.defs.steady_parts(d) { around.defs.lasts(f, p, 0) } else { !around.defs.steady(d) }
    };
    let found: Vec<usize> = (0..f.params.len()).filter(|i| once(&f.params[*i])).collect();
    body(f, around);
    if found.is_empty() {
        return;
    }
    let owner = around.class.as_ref().map_or(String::new(), |c| format!("{}.", c.0));
    let f = Rc::make_mut(f);
    for i in found {
        let p = &mut f.params[i];
        let span = p.default.as_ref().map_or(p.name.span, |d| d.span);
        let own = name(&format!("{}{OF}{owner}{}", p.name.name, f.name.name), span);
        // The type may name a parameter of the function itself.
        let ty = p.ty.clone().filter(|_| f.generics.is_empty() && p.default.as_ref().is_some_and(is_new));
        let value = p.default.replace(own.clone());
        // Functions are called in the order of the body.
        let waits = value.as_ref().is_some_and(has_call) && !around.calls.is_empty() && around.calls.iter().all(|c| c.lo < span.lo);
        let late = waits || value.as_ref().is_some_and(of_class);
        let value = value.map(|mut v| {
            if let Some((class, names)) = around.class.as_ref().filter(|_| late) {
                rewrite_expr(&mut v, &mut |e| match &e.kind {
                    ExprKind::Name(n) if names.contains(n) => *e = attr(class, &ident(n.clone(), e.span), e.span),
                    _ => {}
                });
            }
            v
        });
        let out = if late { &mut *behind } else { &mut *kept };
        out.push(StmtKind::Decl { kind: DeclKind::Var, target: own, ty, value });
    }
}

/// The functions inside `f`.
fn body(f: &mut Rc<FuncDef>, around: &Around) {
    if has_functions(&f.body) {
        let f = Rc::make_mut(f);
        let params: Vec<Name> = f.params.iter().map(|p| p.name.name.clone()).collect();
        let mut locals = around.locals.clone().unwrap_or_default();
        locals.extend(scan::plain_locals(&f.body, &params, false).into_keys());
        block_names(&f.body, &mut locals);
        locals.extend(params);
        block(&mut f.body, &Around { locals: Some(locals), class: None, calls: vec![], ..*around });
    }
}

/// Names that belong to blocks: of loops, `except ... as e`, patterns, local functions.
fn block_names(b: &Block, out: &mut HashSet<Name>) {
    for s in b {
        let mut found = vec![];
        match &s.kind {
            StmtKind::For { target, .. } | StmtKind::Decl { target, .. } => scan::target_names(target, &mut found),
            StmtKind::Func(f) => drop(out.insert(f.name.name.clone())),
            StmtKind::Try { handlers, .. } => out.extend(handlers.iter().filter_map(|h| h.name.as_ref()).map(|n| n.name.clone())),
            StmtKind::Match { arms, .. } => {
                let mut names = vec![];
                arms.iter().flat_map(|a| &a.patterns).for_each(|p| scan::pattern_names(p, &mut names));
                out.extend(names);
            }
            _ => {}
        }
        out.extend(found.into_iter().map(|n| n.0));
        scan::child_blocks(s).for_each(|b| block_names(b, out));
    }
}

fn has_call(e: &Expr) -> bool {
    let mut found = matches!(e.kind, ExprKind::Call { .. });
    each_child(e, &mut |x| found |= has_call(x));
    found
}

/// A new list, set or dict, or a tuple with one.
fn is_new(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Tuple(xs) => xs.iter().any(is_new),
        ExprKind::List(_) | ExprKind::Dict(_) | ExprKind::Set(_) | ExprKind::ListComp { .. } | ExprKind::SetComp { .. } | ExprKind::DictComp { .. } => true,
        ExprKind::Call { callee, .. } => matches!(&callee.kind, ExprKind::Name(n) if matches!(&**n, "list" | "dict" | "set" | "deque" | "defaultdict" | "Counter" | "OrderedDict")),
        _ => false,
    }
}

/// `[[0], [1]]`: a new list, set or dict inside another value
fn is_deep(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().any(is_new),
        ExprKind::Dict(xs) => xs.iter().any(|x| is_new(&x.1)),
        ExprKind::ListComp { elt, .. } => is_new(elt),
        ExprKind::DictComp { value, .. } => is_new(value),
        ExprKind::Call { args, .. } => args.iter().any(|a| is_deep(&a.value)),
        _ => false,
    }
}

/// `[]`, `{}`, `set()`: false in a condition.
fn is_empty(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::List(xs) => xs.is_empty(),
        ExprKind::Dict(xs) => xs.is_empty(),
        ExprKind::Call { args, .. } => args.is_empty(),
        _ => false,
    }
}

impl Defs {
    /// The parts of a new list, set or dict stay the same.
    fn steady_parts(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Call { args, .. } => args.iter().all(|a| self.steady(&a.value) || is_new(&a.value) && self.steady_parts(&a.value)),
            _ => self.steady(e),
        }
    }
}

fn has_functions(b: &Block) -> bool {
    b.iter().any(|s| matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) || scan::child_blocks(s).any(has_functions))
}

/// What a function does with the value of its parameter `name`.
struct Use<'d> {
    defs: &'d Defs,
    name: &'d Name,
    /// The default has elements.
    full: bool,
    /// The default has lists, sets or dicts inside: a part of it counts like the whole value.
    deep: bool,
    /// Calls that were followed.
    depth: u32,
    /// Something changes it, or somebody else gets it, who may do that.
    changed: bool,
    /// The name gets another value.
    replaced: bool,
}

impl Use<'_> {
    fn is(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Name(m) if m == self.name)
    }

    fn part(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } if self.is(obj) || self.part(obj))
    }

    /// The value of `e` is, or contains, the list itself: `items`, `items if ok else xs`, `(items, 1)`
    fn gives(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Cond { then, other, .. } => self.gives(then) || self.gives(other),
            ExprKind::Or(a, b) => self.full && self.gives(a) || self.gives(b),
            ExprKind::Tuple(xs) | ExprKind::List(xs) => xs.iter().any(|x| self.gives(x)),
            ExprKind::Dict(xs) => xs.iter().any(|x| x.0.is_some() && self.gives(&x.1)),
            ExprKind::Walrus { value, .. } => self.gives(value),
            _ => self.is(e) || self.deep && self.holds(e),
        }
    }

    /// `rows[0]`, `rows[0][1:]`, `rows.values()`, `enumerate(rows)`, `*rows`
    fn holds(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } | ExprKind::Attr { obj, .. } => self.is(obj) || self.holds(obj),
            ExprKind::Star(x) => self.is(x) || self.holds(x),
            ExprKind::Call { callee, args } => match &callee.kind {
                ExprKind::Name(n) => matches!(&**n, "enumerate" | "zip" | "reversed" | "list" | "tuple" | "iter" | "next" | "sorted") && args.iter().any(|a| self.is(&a.value) || self.holds(&a.value)),
                _ => self.holds(callee),
            },
            _ => false,
        }
    }

    fn block(&mut self, b: &Block) {
        for s in b {
            match &s.kind {
                StmtKind::For { iter, .. } => self.changed |= self.deep && self.gives(iter),
                StmtKind::Assign { targets, value } => {
                    let mut names = vec![];
                    targets.iter().for_each(|t| scan::target_names(t, &mut names));
                    self.replaced |= names.iter().any(|x| x.0 == *self.name);
                    self.changed |= self.gives(value) || targets.iter().any(|t| self.part(t));
                }
                StmtKind::Decl { target, value, .. } => {
                    self.replaced |= self.is(target);
                    self.changed |= value.as_ref().is_some_and(|v| self.gives(v));
                }
                StmtKind::Return(Some(e)) | StmtKind::Yield(Some(e)) => self.changed |= self.gives(e),
                StmtKind::AugAssign { target, .. } => self.changed |= self.is(target) || self.part(target),
                StmtKind::Del(e) => self.changed |= self.part(e),
                StmtKind::Func(f) if !f.params.iter().any(|p| p.name.name == *self.name) => self.block(&f.body),
                _ => {}
            }
            scan::stmt_exprs(s).for_each(|e| self.expr(e));
            scan::child_blocks(s).for_each(|b| self.block(b));
        }
    }

    fn expr(&mut self, e: &Expr) {
        if let ExprKind::Call { callee, args } = &e.kind {
            if let ExprKind::Attr { obj, name, .. } = &callee.kind {
                self.changed |= (self.is(obj) || self.part(obj)) && CHANGES.contains(&&*name.name);
                self.changed |= KEEPS.contains(&&*name.name) && args.iter().any(|a| self.gives(&a.value));
            }
            for (i, a) in args.iter().enumerate() {
                if self.gives(&a.value) {
                    self.changed |= self.handed_on(callee, i, a.name.as_ref());
                }
            }
        }
        if let ExprKind::Lambda { body: LambdaBody::Expr(x), .. } = &e.kind {
            self.changed |= self.gives(x);
        }
        each_child(e, &mut |x| self.expr(x));
    }

    /// `callee` is a function of the module that changes or keeps its argument `i`.
    fn handed_on(&self, callee: &Expr, i: usize, arg: Option<&Ident>) -> bool {
        if self.depth > 3 {
            return false;
        }
        let takes = |f: &FuncDef, skip: usize| {
            let p = match arg {
                Some(n) => f.params.iter().find(|p| p.name.name == n.name),
                None => f.params.get(i + skip),
            };
            p.is_some_and(|p| self.defs.lasts(f, p, self.depth + 1))
        };
        match &callee.kind {
            ExprKind::Name(n) => self.defs.funcs.get(n).is_some_and(|f| takes(f, usize::from(*f.name.name != **n))),
            ExprKind::Attr { name, .. } => self.defs.methods.get(&name.name).is_some_and(|ms| ms.iter().any(|f| takes(f, 1))),
            _ => false,
        }
    }
}
