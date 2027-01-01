//! `x = int(x)`: from there on the name stands for a value of another type. A variable has one type, so when the checker
//! finds a value that does not fit, the values of that name which never meet get a variable each, and the program is
//! checked once more. Two values meet where a use may see either of them:
//!
//! ```text
//! n = input()          n = input()              n = 1                 stays one variable:
//! n = int(n)      =>   n2 = int(n)              if test: n = "a"      `print` sees both
//! print(n + 1)         print(n2 + 1)            print(n)
//! ```
//!
//! A function that uses the variable may see every value it gets from then on.
//!
//! `own_variables` does something similar in advance: `x = 1` in a function inside another one makes a variable of that
//! function, as in Python, even if the outer one has an `x`.

use crate::decorate::{blocks_mut, exprs_mut, parts_mut};
use crate::modules::ModId;
use crate::scan::{self, Name};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

/// An assignment that does not fit its variable.
pub type Site = (ModId, Name, Span);

/// Separates the name that the user wrote from the number of the variable. No identifier contains it.
pub const MARK: char = '\u{2063}';

/// Shows variables under the name that they have in the program, and the class of generators that get values as
/// `Generator[Y, S, R]`.
pub fn plain_names(d: &mut Diag) {
    let clean = |t: &mut String| {
        if t.contains("__Sending[") {
            *t = t.replace("__Sending[", "Generator[");
        }
        if t.contains(MARK) {
            let mut parts = t.split(MARK);
            let first = parts.next().unwrap_or_default().to_string();
            *t = parts.fold(first, |t, p| {
                let p = p.trim_start_matches(|c: char| c.is_ascii_digit());
                // `total.raw` of a decorated function is `total`, too.
                t + crate::decorate::ENDS.iter().find_map(|end| p.strip_prefix(end)).unwrap_or(p)
            });
        }
    };
    let msg = |m: &mut wear_syntax::diag::Msg| {
        clean(&mut m.en);
        clean(&mut m.id);
    };
    msg(&mut d.msg);
    d.notes.iter_mut().for_each(|n| msg(&mut n.1));
    d.help.iter_mut().for_each(msg);
}

/// Plain assignments in inner functions make variables of their own, unless there is a `nonlocal` or the function first
/// reads the variable of the outer one (`count += 1`; Python has an error there, here it means the outer one).
pub fn own_variables(b: &mut Block, diags: &mut Vec<Diag>) {
    let mut count = 0;
    each_function(b, &mut |f| own(f, &HashSet::new(), &mut count, diags));
}

fn own(f: &mut FuncDef, outer: &HashSet<Name>, count: &mut usize, diags: &mut Vec<Diag>) {
    let mut inside = false;
    each_function(&mut f.body, &mut |_| inside = true);
    if outer.is_empty() && !inside {
        return;
    }
    let mut made = Made::default();
    made.block(&f.body);
    let is_param = |n: &Name| f.params.iter().any(|p| p.name.name == *n);
    let mut names = outer.clone();
    names.extend(f.params.iter().map(|p| p.name.name.clone()));
    for (n, at) in &made.names {
        if outer.contains(n) && !is_param(n) && !made.outer.contains(n) {
            unshare(&mut f.body);
            let mut w = Webs { whole: true, ..Webs::new(n) };
            w.block(&f.body);
            if !w.bad && !w.nodes.iter().any(|n| n.lost) {
                *count += 1;
                let new: Name = format!("{}{MARK}0{count}", n.split(MARK).next().unwrap_or(n)).into();
                if w.nodes.iter().all(|n| n.def) && !n.starts_with('_') {
                    diags.push(
                        Diag::warning(
                            *at,
                            format!("`{new}` is a new variable of `{}`, and nothing reads it", f.name.name),
                            format!("`{new}` adalah variabel baru milik `{}`, dan tidak ada yang membacanya", f.name.name),
                        )
                        .help(
                            format!("write `nonlocal {new}` in `{}` to change the variable of the function around it", f.name.name),
                            format!("tulis `nonlocal {new}` di dalam `{}` untuk mengubah variabel milik fungsi di luarnya", f.name.name),
                        ),
                    );
                }
                everywhere(&mut f.body, n, &new);
                names.insert(new);
                continue;
            }
        }
        names.insert(n.clone());
    }
    each_function(&mut f.body, &mut |g| own(g, &names, count, diags));
}

/// The functions directly in a block, methods of its classes included.
fn each_function(b: &mut Block, f: &mut dyn FnMut(&mut FuncDef)) {
    for s in b {
        match &mut s.kind {
            StmtKind::Func(g) => f(Rc::make_mut(g)),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| f(Rc::make_mut(m))),
            _ => blocks_mut(s, &mut |b| each_function(b, f)),
        }
    }
}

/// The variables that a function makes with plain assignments.
#[derive(Default)]
struct Made {
    names: Vec<(Name, Span)>,
    /// `nonlocal`, `global`
    outer: HashSet<Name>,
}

impl Made {
    fn block(&mut self, b: &Block) {
        for s in b {
            let mut found = vec![];
            match &s.kind {
                StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| scan::target_names(t, &mut found)),
                StmtKind::Decl { kind: DeclKind::Bare, target, .. } | StmtKind::For { target, .. } => scan::target_names(target, &mut found),
                StmtKind::Global(names) | StmtKind::Nonlocal(names) => self.outer.extend(names.iter().map(|n| n.name.clone())),
                _ => {}
            }
            scan::stmt_exprs(s).into_iter().for_each(|e| scan::walrus_names(e, &mut found));
            for f in found {
                if !self.names.iter().any(|n| n.0 == f.0) {
                    self.names.push(f);
                }
            }
            scan::child_blocks(s).into_iter().for_each(|b| self.block(b));
        }
    }
}

/// Splits the variable `name` of the innermost function around `at`. False: all its values meet. `sure`: the value there
/// does not fit, so other ways may be tried, too.
pub fn split(body: &mut Block, name: &Name, at: Span, sure: bool, count: &mut usize) -> bool {
    if !sure {
        let plain = inner_with(body, at, count, &mut |b, params, count| apply(b, params, name, false, count));
        return plain.unwrap_or_else(|| apply(body, None, name, false, count));
    }
    inner(body, name, at, count).unwrap_or_else(|| apply_at(body, None, name, at, count))
}

fn apply_at(body: &mut Block, params: Option<&[Param]>, name: &Name, at: Span, count: &mut usize) -> bool {
    // An earlier split may have given this assignment another variable.
    let (mut here, mut of_loop) = (false, false);
    each_statement(body, &mut |s| {
        let StmtKind::Assign { targets, value } = &s.kind else { return };
        if targets.iter().any(|t| t.span == at && is_name(t, name)) {
            here = true;
            of_loop = matches!(&value.kind, ExprKind::Name(n) if n.starts_with("__for_"));
        }
    });
    apply(body, params, name, false, count)
        || here && joined(body, params, name, at, count)
        // `show(lambda: c.exp())` and later `for c in text:`: the lambda most likely means the first `c`.
        || of_loop && apply(body, params, name, true, count)
        || here && own_start(body, params, name, count)
}

/// A function is compiled for the types of its arguments, and then a test of their types has one answer. So the variable
/// behind it gets its value in every branch:
///
/// ```text
/// if isinstance(o, int): o = Vec(o)            if isinstance(o, int): o2 = Vec(o); o3 = o2
/// return Vec(self.x + o.x)               =>    else: o3 = o
///                                              return Vec(self.x + o3.x)
/// ```
fn joined(body: &mut Block, params: Option<&[Param]>, name: &Name, at: Span, count: &mut usize) -> bool {
    let mut new = body.clone();
    unshare(&mut new);
    if !with_copies(&mut new, name, at) {
        return false;
    }
    let mut w = Webs::new(name);
    if params.is_some_and(|ps| ps.iter().any(|p| p.name.name == *name)) {
        w.def(0);
    }
    w.block(&new);
    // A copy of a variable without a value would be an error that the program does not have.
    let copies = |w: &Webs, s: &Stmt| match &s.kind {
        // One of another variable comes from an earlier round.
        StmtKind::Assign { value, .. } if is_copy(s) && is_name(value, name) => w.ids.get(&addr(value)).map(|&i| w.nodes[i].lost),
        _ => Some(false),
    };
    let mut lost = false;
    clean(&mut new, &mut |s| match copies(&w, s) {
        Some(l) => {
            lost |= l;
            true
        }
        // Nothing gets there.
        None => false,
    });
    if lost || !apply(&mut new, params, name, false, count) {
        return false;
    }
    *body = new;
    true
}

/// `d = d[k]` in a loop, where `d` is a parameter: the function starts with a variable of its own, which may hold more.
fn own_start(body: &mut Block, params: Option<&[Param]>, name: &Name, count: &mut usize) -> bool {
    let Some(p) = params.and_then(|ps| ps.iter().find(|p| p.name.name == *name)).filter(|p| p.ty.is_none()) else { return false };
    let mut w = Webs::new(name);
    w.def(0);
    unshare(body);
    w.block(body);
    if w.bad {
        return false;
    }
    *count += 1;
    let new: Name = format!("{}{MARK}{count}", name.split(MARK).next().unwrap_or(name)).into();
    everywhere(body, name, &new);
    let at = p.name.span;
    body.insert(0, Stmt { kind: StmtKind::Assign { targets: vec![crate::decorate::name(&new, at)], value: crate::decorate::name(name, at) }, span: at });
    true
}

/// `x3 = x2`, made by `with_copies`.
fn is_copy(s: &Stmt) -> bool {
    let StmtKind::Assign { targets, value } = &s.kind else { return false };
    let base = |e: &Expr| match &e.kind {
        ExprKind::Name(n) => Some(n.split(MARK).next().unwrap_or(n).to_string()),
        _ => None,
    };
    matches!(&targets[..], [t] if t.span == value.span && base(t).is_some() && base(t) == base(value))
}

/// Removes the statements for which `keep` is false.
fn clean(b: &mut Block, keep: &mut dyn FnMut(&Stmt) -> bool) {
    b.retain(|s| !is_copy(s) || keep(s));
    for s in b {
        if !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) {
            blocks_mut(s, &mut |b| clean(b, keep));
        }
    }
}

/// Ends the branches of the tests around `at` with `name = name`. False: there is no test that says something about types.
fn with_copies(b: &mut Block, name: &Name, at: Span) -> bool {
    let holds = |s: Span| s.file == at.file && s.lo <= at.lo && at.hi <= s.hi;
    let mut done = false;
    for s in b {
        if !holds(s.span) || matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) || is_copy(s) {
            continue;
        }
        blocks_mut(s, &mut |b| done |= with_copies(b, name, at));
        let StmtKind::If { branches, orelse } = &mut s.kind else { continue };
        let Some(span) = branches.iter().find(|b| tests_type(&b.0, name)).map(|b| b.0.span) else { continue };
        let base = name.split(MARK).next().unwrap_or(name);
        let joined = |b: &Block| b.iter().any(|s| is_copy(s) && matches!(&s.kind, StmtKind::Assign { value, .. } if matches!(&value.kind, ExprKind::Name(n) if n.split(MARK).next() == Some(base))));
        if branches.iter().any(|b| joined(&b.1)) {
            continue;
        }
        let blocks = branches.iter_mut().map(|b| &mut b.1).chain([orelse.get_or_insert_with(Vec::new)]);
        for b in blocks {
            let copy = || crate::decorate::name(name, span);
            b.push(Stmt { kind: StmtKind::Assign { targets: vec![copy()], value: copy() }, span });
        }
        done = true;
    }
    done
}

/// `isinstance(x, int)`, `type(x) is str`, `x is None`, `not callable(f)`
fn tests_type(e: &Expr, name: &Name) -> bool {
    match &e.kind {
        ExprKind::Not(a) => tests_type(a, name),
        ExprKind::And(a, b) | ExprKind::Or(a, b) => tests_type(a, name) || tests_type(b, name),
        ExprKind::Call { callee, .. } => matches!(&callee.kind, ExprKind::Name(n) if matches!(&**n, "isinstance" | "callable" | "hasattr" | "issubclass")),
        ExprKind::Compare(a, rest) => {
            let of_type = |e: &Expr| matches!(&e.kind, ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "type"));
            of_type(a) || is_name(a, name) && matches!(rest[..], [(CmpOp::Is | CmpOp::IsNot, _)])
        }
        _ => false,
    }
}

/// `xs = [x / 2 for x in xs]` in a loop of a function that was given a list of ints:
///
/// ```text
/// def halve(xs):                               def halve(xs):
///     for i in range(3):                           ys = __as_floats(xs)
///         xs = [x / 2 for x in xs]       =>        for i in range(3):
///     return xs                                        ys = __as_floats([x / 2 for x in ys])
///                                                  return ys
/// ```
pub fn float_list(body: &mut Block, name: &Name, at: Span, count: &mut usize) -> bool {
    let mut change = |body: &mut Block, params: Option<&[Param]>, count: &mut usize| {
        let mut outer = false;
        each_statement(body, &mut |s| outer |= matches!(&s.kind, StmtKind::Global(ns) | StmtKind::Nonlocal(ns) if ns.iter().any(|n| n.name == *name)));
        let mut found = false;
        if outer {
            return false;
        }
        each_statement(body, &mut |s| {
            let StmtKind::Assign { targets, value } = &mut s.kind else { return };
            let is_it = matches!(&targets[..], [Expr { kind: ExprKind::Name(n), .. }] if n == name);
            let done = matches!(&value.kind, ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Name(n) if &**n == FLOATS));
            if is_it && !done {
                found |= targets[0].span == at;
                let old = value.clone();
                *value = crate::decorate::call(crate::decorate::name(FLOATS, old.span), vec![old.clone()], old.span);
            }
        });
        if found {
            copy_param(body, params, name, count, &|x| {
                let at = x.span;
                crate::decorate::call(crate::decorate::name(FLOATS, at), vec![x], at)
            });
        }
        found
    };
    inner_with(body, at, count, &mut change).unwrap_or_else(|| change(body, None, count))
}

/// `x = f(x)` in a loop, where `f` comes from a list of functions of different types:
///
/// ```text
/// def run(fs, x):                 def run(fs, x):
///     for f in fs:                    y = x
///         x = f(x)         =>         for f in fs: y = f(y)
///     return x                        return y
/// ```
///
/// A parameter has the type of its argument; the new variable can hold more. False if `name` is no parameter.
pub fn own_param(body: &mut Block, name: &Name, at: Span, count: &mut usize) -> bool {
    let mut change = |body: &mut Block, params: Option<&[Param]>, count: &mut usize| {
        let untyped = params.is_some_and(|ps| ps.iter().any(|p| p.name.name == *name && p.ty.is_none()));
        untyped && copy_param(body, params, name, count, &|x| x)
    };
    inner_with(body, at, count, &mut change).unwrap_or(false)
}

/// The function uses a new variable with the value `first(name)` in the place of the parameter `name`.
fn copy_param(body: &mut Block, params: Option<&[Param]>, name: &Name, count: &mut usize, first: &dyn Fn(Expr) -> Expr) -> bool {
    let Some(p) = params.and_then(|ps| ps.iter().find(|p| p.name.name == *name)) else { return false };
    *count += 1;
    let new: Name = format!("{}{MARK}{count}", name.split(MARK).next().unwrap_or(name)).into();
    let at = p.name.span;
    crate::decorate::rewrite(body, &mut |e| {
        if let ExprKind::Name(n) = &mut e.kind {
            if n == name {
                *n = new.clone();
            }
        }
    });
    let value = first(crate::decorate::name(name, at));
    body.insert(0, Stmt { kind: StmtKind::Assign { targets: vec![crate::decorate::name(&new, at)], value }, span: at });
    true
}

/// In the prelude: the same with floats in the place of ints.
pub const FLOATS: &str = "__as_floats";

/// The statements of one function, without those of the functions in it.
fn each_statement(b: &mut Block, f: &mut dyn FnMut(&mut Stmt)) {
    for s in b {
        f(s);
        if !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) {
            blocks_mut(s, &mut |b| each_statement(b, f));
        }
    }
}

fn inner(b: &mut Block, name: &Name, at: Span, count: &mut usize) -> Option<bool> {
    inner_with(b, at, count, &mut |b, params, count| apply_at(b, params, name, at, count))
}

/// Calls `change` for the body of the innermost function around `at`.
type Change<'c> = &'c mut dyn FnMut(&mut Block, Option<&[Param]>, &mut usize) -> bool;
fn inner_with(b: &mut Block, at: Span, count: &mut usize, change: Change) -> Option<bool> {
    let holds = |s: Span| s.file == at.file && s.lo <= at.lo && at.hi <= s.hi;
    let function = |f: &mut Rc<FuncDef>, count: &mut usize, change: Change| {
        if !holds(f.span) {
            return None;
        }
        let f = Rc::make_mut(f);
        let deeper = inner_with(&mut f.body, at, count, change);
        Some(deeper.unwrap_or_else(|| change(&mut f.body, Some(&f.params), count)))
    };
    for s in b {
        let done = match &mut s.kind {
            StmtKind::Func(f) => function(f, count, change),
            StmtKind::Class(c) if holds(c.span) => Rc::make_mut(c).methods.iter_mut().find_map(|m| function(m, count, change)),
            StmtKind::Enum(c) if holds(c.span) => Rc::make_mut(c).methods.iter_mut().find_map(|m| function(m, count, change)),
            StmtKind::Extend(c) if holds(c.span) => Rc::make_mut(c).methods.iter_mut().find_map(|m| function(m, count, change)),
            _ => {
                let mut done = None;
                blocks_mut(s, &mut |b| done = done.or_else(|| inner_with(b, at, count, change)));
                done
            }
        };
        if done.is_some() {
            return done;
        }
    }
    None
}

/// `params` is absent for the code of a module. `at_once`: functions inside see only the value that the variable has
/// where they are made.
fn apply(body: &mut Block, params: Option<&[Param]>, name: &Name, at_once: bool, count: &mut usize) -> bool {
    // The nodes are known by their addresses, so nothing may move from here on.
    unshare(body);
    let mut w = Webs { at_once, ..Webs::new(name) };
    const PARAM: usize = 0;
    const END: usize = 1;
    if params.is_some_and(|ps| ps.iter().any(|p| p.name.name == *name)) {
        w.def(PARAM);
    }
    w.block(body);
    if params.is_none() && !at_once {
        // Other modules see the last value.
        w.now.live &= !w.now.defs.is_empty();
        w.used(END);
    }
    if w.bad || w.nodes.iter().any(|n| n.lost && !n.met) {
        return false;
    }
    let webs: BTreeSet<usize> = (0..w.nodes.len()).filter(|&i| w.nodes[i].def).map(|i| w.root(i)).collect();
    let end = w.ids.get(&END).map(|&i| w.root(i));
    let Some(&first) = webs.first().filter(|_| webs.len() > 1) else { return false };
    let keep = end.unwrap_or(first);
    let base = name.split(MARK).next().unwrap_or(name);
    let mut titles: HashMap<usize, Name> = HashMap::new();
    for i in webs.into_iter().filter(|&i| i != keep) {
        *count += 1;
        titles.insert(i, format!("{base}{MARK}{count}").into());
    }
    let new: HashMap<usize, Name> = w.ids.iter().filter_map(|(at, &i)| Some((*at, titles.get(&w.root(i))?.clone()))).collect();
    rename(body, name, &new);
    true
}

/// What holds at one place of the program.
#[derive(Clone, Default, PartialEq)]
struct Flow {
    live: bool,
    /// The assignments whose value the variable may have.
    defs: BTreeSet<usize>,
    /// The functions that exist by now and use the variable.
    closures: BTreeSet<usize>,
}

impl Flow {
    fn join(&mut self, o: &Flow) {
        if o.live {
            self.live = true;
            self.defs.extend(&o.defs);
            self.closures.extend(&o.closures);
        }
    }
}

struct Node {
    parent: usize,
    def: bool,
    /// A use that some value reaches.
    met: bool,
    /// A use that was reached without a value.
    lost: bool,
}

#[derive(Default)]
struct Loop {
    breaks: Flow,
    continues: Flow,
}

#[derive(Default)]
struct Tried {
    raises: Flow,
    /// Left with `return`, `break` or `continue`.
    leaves: Flow,
}

struct Webs<'n> {
    name: &'n Name,
    ids: HashMap<usize, usize>,
    nodes: Vec<Node>,
    now: Flow,
    loops: Vec<Loop>,
    tries: Vec<Tried>,
    /// Everything of this name is going to get the new one, so other things may have it, too.
    whole: bool,
    at_once: bool,
    /// The variable is used in a way that is not understood here.
    bad: bool,
}

fn addr<T>(x: &T) -> usize {
    x as *const T as usize
}

fn is_name(e: &Expr, name: &Name) -> bool {
    matches!(&e.kind, ExprKind::Name(n) if n == name)
}

fn imports(i: &Import, name: &Name) -> bool {
    match i {
        Import::Module { path, alias } => alias.as_ref().or(path.first()).is_some_and(|n| n.name == *name),
        Import::From { names, .. } => names.iter().any(|(n, alias)| alias.as_ref().unwrap_or(n).name == *name),
        Import::File { .. } => false,
    }
}

fn binds(target: &Expr, name: &Name) -> bool {
    let mut names = vec![];
    scan::target_names(target, &mut names);
    names.iter().any(|n| n.0 == *name)
}

impl<'n> Webs<'n> {
    fn new(name: &'n Name) -> Self {
        Webs { name, ids: HashMap::new(), nodes: vec![], now: Flow { live: true, ..Flow::default() }, loops: vec![], tries: vec![], whole: false, at_once: false, bad: false }
    }

    fn node(&mut self, at: usize) -> usize {
        let next = self.nodes.len();
        let i = *self.ids.entry(at).or_insert(next);
        if i == next {
            self.nodes.push(Node { parent: next, def: false, met: false, lost: false });
        }
        i
    }

    fn root(&self, mut i: usize) -> usize {
        while self.nodes[i].parent != i {
            i = self.nodes[i].parent;
        }
        i
    }

    fn meet(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        // The first one stands for all: it keeps the name.
        self.nodes[a.max(b)].parent = a.min(b);
    }

    fn def(&mut self, at: usize) {
        if !self.now.live {
            return;
        }
        let i = self.node(at);
        self.nodes[i].def = true;
        for c in self.now.closures.clone() {
            self.meet(c, i);
        }
        self.now.defs = BTreeSet::from([i]);
    }

    fn used(&mut self, at: usize) {
        if !self.now.live {
            return;
        }
        let i = self.node(at);
        for d in self.now.defs.clone() {
            self.meet(d, i);
        }
        let met = !self.now.defs.is_empty();
        self.nodes[i].met |= met;
        self.nodes[i].lost |= !met;
    }

    fn captured(&mut self, at: usize) {
        if self.now.live {
            let i = self.node(at);
            for d in self.now.defs.clone() {
                self.meet(d, i);
            }
            self.now.closures.insert(i);
        }
    }

    fn raises(&mut self) {
        if let Some(t) = self.tries.last_mut() {
            t.raises.join(&self.now);
        }
    }

    fn leaves(&mut self) {
        self.tries.iter_mut().for_each(|t| t.leaves.join(&self.now));
        self.now = Flow::default();
    }

    /// Runs `f`, which may also be left out.
    fn maybe(&mut self, f: impl FnOnce(&mut Self)) {
        let without = self.now.clone();
        f(self);
        self.now.join(&without);
    }

    /// `pass` checks one round and tells what holds when the loop ends before it.
    fn repeat(&mut self, mut pass: impl FnMut(&mut Self) -> Flow) -> (Flow, Flow) {
        let mut head = self.now.clone();
        loop {
            self.now = head.clone();
            self.loops.push(Loop::default());
            let exit = pass(self);
            let l = self.loops.pop().unwrap_or_default();
            let mut next = head.clone();
            next.join(&self.now);
            next.join(&l.continues);
            if next == head {
                return (exit, l.breaks);
            }
            head = next;
        }
    }

    fn block(&mut self, b: &Block) {
        b.iter().for_each(|s| self.stmt(s));
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Expr(e) => {
                self.expr(e);
                if ends(e) {
                    self.now = Flow::default();
                }
            }
            StmtKind::Del(e) | StmtKind::YieldFrom(e) => self.expr(e),
            StmtKind::Decl { kind, target, ty, value } => {
                value.iter().for_each(|v| self.expr(v));
                if (*kind != DeclKind::Bare || ty.is_some()) && binds(target, self.name) {
                    self.bad = true;
                } else if value.is_some() {
                    self.target(target);
                }
            }
            StmtKind::Assign { targets, value } => {
                self.expr(value);
                targets.iter().for_each(|t| self.target(t));
            }
            StmtKind::AugAssign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
                self.raises();
            }
            StmtKind::If { branches, orelse } => {
                let mut after = Flow::default();
                for (cond, body) in branches {
                    self.expr(cond);
                    let no = self.now.clone();
                    self.block(body);
                    after.join(&self.now);
                    self.now = no;
                }
                orelse.iter().for_each(|b| self.block(b));
                self.now.join(&after);
            }
            StmtKind::While { cond, body, orelse } => {
                let endless = matches!(cond.kind, ExprKind::Bool(true) | ExprKind::Int(1));
                let (exit, breaks) = self.repeat(|w| {
                    w.expr(cond);
                    let exit = if endless { Flow::default() } else { w.now.clone() };
                    w.block(body);
                    exit
                });
                self.now = exit;
                orelse.iter().for_each(|b| self.block(b));
                self.now.join(&breaks);
            }
            StmtKind::For { target, iter, body, orelse } => {
                self.expr(iter);
                let (exit, breaks) = self.repeat(|w| {
                    w.raises();
                    let exit = w.now.clone();
                    w.target(target);
                    w.block(body);
                    exit
                });
                self.now = exit;
                orelse.iter().for_each(|b| self.block(b));
                self.now.join(&breaks);
            }
            StmtKind::Match { subject, arms } => {
                self.expr(subject);
                self.raises();
                let mut after = Flow::default();
                for a in arms {
                    let mut names = vec![];
                    a.patterns.iter().for_each(|p| scan::pattern_names(p, &mut names));
                    self.bad |= names.contains(self.name);
                    a.guard.iter().for_each(|g| self.expr(g));
                    let always = a.guard.is_none() && a.patterns.iter().any(|p| matches!(p.kind, PatternKind::Wildcard));
                    let no = if always { Flow::default() } else { self.now.clone() };
                    self.block(&a.body);
                    after.join(&self.now);
                    self.now = no;
                }
                self.now.join(&after);
            }
            StmtKind::Return(e) => {
                e.iter().for_each(|e| self.expr(e));
                self.leaves();
            }
            StmtKind::Yield(e) => {
                e.iter().for_each(|e| self.expr(e));
                self.raises();
            }
            StmtKind::Break | StmtKind::Continue => {
                if let Some(l) = self.loops.last_mut() {
                    let to = if matches!(s.kind, StmtKind::Break) { &mut l.breaks } else { &mut l.continues };
                    to.join(&self.now);
                }
                self.leaves();
            }
            StmtKind::Raise(e, cause) => {
                e.iter().chain(cause).for_each(|e| self.expr(e));
                self.raises();
                self.now = Flow::default();
            }
            StmtKind::Try { body, handlers, orelse, finally } => self.try_stmt(body, handlers, orelse.as_ref(), finally.as_ref()),
            StmtKind::Assert { cond, msg } => {
                self.expr(cond);
                self.maybe(|w| msg.iter().for_each(|m| w.expr(m)));
                self.raises();
            }
            StmtKind::Global(names) | StmtKind::Nonlocal(names) => self.bad |= names.iter().any(|n| n.name == *self.name),
            StmtKind::Import(i) => {
                self.bad |= imports(i, self.name);
                self.raises();
            }
            StmtKind::Func(f) => {
                f.params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| self.expr(d));
                self.bad |= f.name.name == *self.name;
                self.closure(addr(s), &f.params, &f.body);
            }
            StmtKind::Class(c) => {
                self.bad |= c.name.name == *self.name;
                c.methods.iter().for_each(|m| self.closure(addr(s), &m.params, &m.body));
                let defaults = c.methods.iter().flat_map(|m| &m.params).filter_map(|p| p.default.as_ref());
                let fields = c.fields.iter().filter_map(|f| f.default.as_ref());
                let parts = defaults.chain(fields).chain(c.consts.iter().map(|c| &c.2)).chain(c.options.iter().map(|o| &o.value));
                parts.for_each(|e| self.lazy(addr(s), e));
            }
            StmtKind::Enum(c) => {
                self.bad |= c.name.name == *self.name;
                c.methods.iter().for_each(|m| self.closure(addr(s), &m.params, &m.body));
            }
            StmtKind::Extend(c) => c.methods.iter().for_each(|m| self.closure(addr(s), &m.params, &m.body)),
            StmtKind::Pass | StmtKind::Extern(_) | StmtKind::TypeAlias { .. } | StmtKind::Alias { .. } => {}
        }
    }

    fn try_stmt(&mut self, body: &Block, handlers: &[Handler], orelse: Option<&Block>, finally: Option<&Block>) {
        if finally.is_some() {
            self.tries.push(Tried::default());
        }
        self.tries.push(Tried { raises: self.now.clone(), leaves: Flow::default() });
        self.block(body);
        let thrown = self.tries.pop().unwrap_or_default().raises;
        if let Some(t) = self.tries.last_mut() {
            // No handler takes it.
            t.raises.join(&thrown);
        }
        orelse.into_iter().for_each(|b| self.block(b));
        let mut after = self.now.clone();
        for h in handlers {
            self.now = thrown.clone();
            self.bad |= h.name.as_ref().is_some_and(|n| n.name == *self.name);
            self.block(&h.body);
            // The handler of a `with` statement raises the error again, but for the few objects that swallow it.
            // Values are missing then, and the checker sees that.
            if h.name.as_ref().is_none_or(|n| !n.name.starts_with("__error")) {
                after.join(&self.now);
            }
        }
        if let Some(f) = finally {
            let t = self.tries.pop().unwrap_or_default();
            self.now = t.raises;
            self.now.join(&t.leaves);
            self.block(f);
            self.raises();
            self.now = after.clone();
            self.block(f);
            return;
        }
        self.now = after;
    }

    fn target(&mut self, t: &Expr) {
        match &t.kind {
            ExprKind::Name(n) => {
                if n == self.name {
                    self.def(addr(t));
                }
            }
            ExprKind::Tuple(ts) | ExprKind::List(ts) => {
                self.raises();
                ts.iter().for_each(|t| self.target(t));
            }
            ExprKind::Star(t) => self.target(t),
            _ => {
                self.expr(t);
                self.raises();
            }
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(_) => {
                if is_name(e, self.name) {
                    self.used(addr(e));
                }
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None => {}
            ExprKind::Walrus { name, value } => {
                self.expr(value);
                if name.name == *self.name {
                    self.def(addr(e));
                }
            }
            ExprKind::And(a, b) | ExprKind::Or(a, b) | ExprKind::Coalesce(a, b) => {
                self.expr(a);
                self.maybe(|w| w.expr(b));
            }
            ExprKind::Cond { cond, then, other } => {
                self.expr(cond);
                let no = self.now.clone();
                self.expr(then);
                let yes = std::mem::replace(&mut self.now, no);
                self.expr(other);
                self.now.join(&yes);
            }
            ExprKind::Compare(a, rest) => {
                self.expr(a);
                rest.iter().take(1).for_each(|r| self.expr(&r.1));
                self.maybe(|w| rest.iter().skip(1).for_each(|r| w.expr(&r.1)));
                self.raises();
            }
            ExprKind::Lambda { params, body } => {
                params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| self.expr(d));
                match body {
                    LambdaBody::Block(b) => self.closure(addr(e), params, b),
                    LambdaBody::Expr(b) if params.iter().all(|p| p.name.name != *self.name) => self.lazy(addr(e), b),
                    _ => {}
                }
            }
            ExprKind::ListComp { elt, clauses } | ExprKind::SetComp { elt, clauses } => self.comprehension(clauses, &[elt]),
            ExprKind::DictComp { key, value, clauses } => self.comprehension(clauses, &[key, value]),
            ExprKind::GenExp { clauses, .. } => {
                if let Some(CompClause::For { iter, .. }) = clauses.first() {
                    self.expr(iter);
                }
                self.lazy(addr(e), &without_first(e));
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                let now = calls_at_once(callee) || self.at_once && matches!(callee.kind, ExprKind::Name(_));
                for a in args {
                    match &a.value.kind {
                        // `",".join(str(x) for x in xs)` uses all values at once.
                        ExprKind::GenExp { elt, clauses } => self.comprehension(clauses, &[elt]),
                        ExprKind::Lambda { params, body: LambdaBody::Expr(b) } if now && params.iter().all(|p| p.default.is_none()) => {
                            if params.iter().all(|p| p.name.name != *self.name) {
                                self.maybe(|w| w.expr(b));
                            }
                        }
                        _ => self.expr(&a.value),
                    }
                }
                self.raises();
            }
            _ => {
                scan::each_child(e, &mut |c| self.expr(c));
                self.raises();
            }
        }
    }

    fn comprehension(&mut self, clauses: &[CompClause], parts: &[&Expr]) {
        let mut open = 0;
        for c in clauses {
            match c {
                CompClause::For { target, iter } => {
                    self.expr(iter);
                    self.raises();
                    if binds(target, self.name) {
                        // The rest means the one of the comprehension.
                        return;
                    }
                    open += 1;
                }
                CompClause::If(c) => self.maybe(|w| w.expr(c)),
            }
        }
        if open > 0 {
            self.maybe(|w| parts.iter().for_each(|p| w.expr(p)));
        }
        self.raises();
    }

    /// An expression that is evaluated later, perhaps more than once.
    fn lazy(&mut self, at: usize, e: &Expr) {
        let mut found = Found::default();
        found.expr(e, self.name);
        if scan::free_in_expr(e).contains(self.name) {
            self.bad |= !self.whole && found.bound;
            self.captured(at);
        }
    }

    fn closure(&mut self, at: usize, params: &[Param], body: &Block) {
        if params.iter().any(|p| p.name.name == *self.name) {
            return;
        }
        let mut found = Found::default();
        found.block(body, self.name);
        if !found.declared && !scan::unbound_names(&[], body).iter().any(|n| n.0 == *self.name) {
            // It has a variable of its own with this name, or none.
            return;
        }
        self.bad |= !self.whole && found.bound && !found.declared;
        self.captured(at);
    }
}

/// `exit()`, `sys.exit(1)`
fn ends(e: &Expr) -> bool {
    let ExprKind::Call { callee, .. } = &e.kind else { return false };
    match &callee.kind {
        ExprKind::Name(n) => matches!(&**n, "exit" | "quit"),
        ExprKind::Attr { obj, name, .. } => &*name.name == "exit" && matches!(&obj.kind, ExprKind::Name(n) if &**n == "sys"),
        _ => false,
    }
}

/// These call the function they are given before they return.
fn calls_at_once(callee: &Expr) -> bool {
    match &callee.kind {
        ExprKind::Name(n) => matches!(&**n, "sorted" | "min" | "max" | "reduce"),
        ExprKind::Attr { name, .. } => matches!(&*name.name, "sort" | "reduce" | "nlargest" | "nsmallest"),
        _ => false,
    }
}

/// The part of a generator that runs later.
fn without_first(e: &Expr) -> Expr {
    let mut e = e.clone();
    if let ExprKind::GenExp { clauses, .. } = &mut e.kind {
        if let Some(CompClause::For { iter, .. }) = clauses.first_mut() {
            iter.kind = ExprKind::None;
        }
    }
    e
}

/// How a function uses a name, functions inside it included.
#[derive(Default)]
struct Found {
    /// It is also the name of something in there.
    bound: bool,
    /// `global x`, `nonlocal x`
    declared: bool,
}

impl Found {
    fn params(&mut self, params: &[Param], name: &Name) {
        self.bound |= params.iter().any(|p| p.name.name == *name);
        params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| self.expr(d, name));
    }

    fn block(&mut self, b: &Block, name: &Name) {
        for s in b {
            match &s.kind {
                StmtKind::Assign { targets, .. } => self.bound |= targets.iter().any(|t| binds(t, name)),
                StmtKind::Decl { target, .. } | StmtKind::For { target, .. } => self.bound |= binds(target, name),
                StmtKind::Match { arms, .. } => {
                    let mut names = vec![];
                    arms.iter().flat_map(|a| &a.patterns).for_each(|p| scan::pattern_names(p, &mut names));
                    self.bound |= names.contains(name);
                }
                StmtKind::Try { handlers, .. } => self.bound |= handlers.iter().any(|h| h.name.as_ref().is_some_and(|n| n.name == *name)),
                StmtKind::Global(names) | StmtKind::Nonlocal(names) => self.declared |= names.iter().any(|n| n.name == *name),
                StmtKind::Import(i) => self.bound |= imports(i, name),
                StmtKind::Func(f) => {
                    self.bound |= f.name.name == *name;
                    self.params(&f.params, name);
                    self.block(&f.body, name);
                }
                StmtKind::Class(c) => {
                    self.bound |= c.name.name == *name;
                    for m in &c.methods {
                        self.params(&m.params, name);
                        self.block(&m.body, name);
                    }
                }
                _ => {}
            }
            scan::stmt_exprs(s).into_iter().for_each(|e| self.expr(e, name));
            scan::child_blocks(s).into_iter().for_each(|b| self.block(b, name));
        }
    }

    fn expr(&mut self, e: &Expr, name: &Name) {
        match &e.kind {
            ExprKind::Walrus { name: n, .. } => self.bound |= n.name == *name,
            ExprKind::Lambda { params, body } => {
                self.bound |= params.iter().any(|p| p.name.name == *name);
                if let LambdaBody::Block(b) = body {
                    self.block(b, name);
                }
            }
            ExprKind::ListComp { clauses, .. } | ExprKind::SetComp { clauses, .. } | ExprKind::GenExp { clauses, .. } | ExprKind::DictComp { clauses, .. } => {
                self.bound |= clauses.iter().any(|c| matches!(c, CompClause::For { target, .. } if binds(target, name)));
            }
            _ => {}
        }
        scan::each_child(e, &mut |c| self.expr(c, name));
    }
}

/// Makes every function in there the only owner of its code.
fn unshare(b: &mut Block) {
    fn function(f: &mut Rc<FuncDef>) {
        let f = Rc::make_mut(f);
        f.params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(expr);
        unshare(&mut f.body);
    }
    fn expr(e: &mut Expr) {
        if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &mut e.kind {
            unshare(Rc::make_mut(b));
        }
        parts_mut(e, &mut expr);
    }
    for s in b {
        match &mut s.kind {
            StmtKind::Func(f) => function(f),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(function),
            StmtKind::Enum(c) => Rc::make_mut(c).methods.iter_mut().for_each(function),
            StmtKind::Extend(c) => Rc::make_mut(c).methods.iter_mut().for_each(function),
            _ => {}
        }
        exprs_mut(s, &mut expr);
        blocks_mut(s, &mut unshare);
    }
}

/// Gives the nodes in `new` their names.
fn rename(b: &mut Block, old: &Name, new: &HashMap<usize, Name>) {
    fn expr(e: &mut Expr, old: &Name, new: &HashMap<usize, Name>) {
        let title = new.get(&addr(e));
        match (&mut e.kind, title) {
            (ExprKind::Name(n), Some(t)) => *n = t.clone(),
            (ExprKind::Walrus { name, .. }, Some(t)) => name.name = t.clone(),
            (ExprKind::Lambda { params, body }, Some(t)) => {
                params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|d| expr(d, old, new));
                match body {
                    LambdaBody::Expr(b) => everywhere_in(b, old, t),
                    LambdaBody::Block(b) => everywhere(Rc::make_mut(b).as_mut_slice(), old, t),
                }
                return;
            }
            (ExprKind::GenExp { elt, clauses }, Some(t)) => {
                let mut first = true;
                for c in clauses {
                    match c {
                        CompClause::For { iter, .. } if std::mem::take(&mut first) => expr(iter, old, new),
                        CompClause::For { iter, .. } => everywhere_in(iter, old, t),
                        CompClause::If(c) => everywhere_in(c, old, t),
                    }
                }
                everywhere_in(elt, old, t);
                return;
            }
            _ => {}
        }
        parts_mut(e, &mut |e| expr(e, old, new));
    }
    for s in b {
        let title = new.get(&addr(s));
        match (&mut s.kind, title) {
            (StmtKind::Func(f), _) => {
                let f = Rc::make_mut(f);
                f.params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|d| expr(d, old, new));
                if let Some(t) = title {
                    everywhere(&mut f.body, old, t);
                }
            }
            (StmtKind::Class(_) | StmtKind::Enum(_) | StmtKind::Extend(_), Some(t)) => parts_of(s, old, t),
            _ => {}
        }
        exprs_mut(s, &mut |e| expr(e, old, new));
        blocks_mut(s, &mut |b| rename(b, old, new));
    }
}

/// Renames everything of this name, but for parameters and what they stand for.
pub(crate) fn everywhere(b: &mut [Stmt], old: &Name, new: &Name) {
    let one = |n: &mut Ident| {
        if n.name == *old {
            n.name = new.clone();
        }
    };
    for s in b {
        parts_of(s, old, new);
        match &mut s.kind {
            StmtKind::Try { handlers, .. } => handlers.iter_mut().filter_map(|h| h.name.as_mut()).for_each(one),
            StmtKind::Match { arms, .. } => arms.iter_mut().flat_map(|a| &mut a.patterns).for_each(|p| pattern(p, &one)),
            StmtKind::Import(Import::Module { alias: Some(n), .. }) => one(n),
            StmtKind::Import(Import::Module { path, alias }) if path.first().is_some_and(|n| n.name == *old) => {
                *alias = Some(Ident { name: new.clone(), span: path[0].span });
            }
            StmtKind::Import(Import::From { names, .. }) => {
                for (n, alias) in names.iter_mut().filter(|(n, alias)| alias.as_ref().unwrap_or(n).name == *old) {
                    *alias = Some(Ident { name: new.clone(), span: n.span });
                }
            }
            _ => {}
        }
        exprs_mut(s, &mut |e| everywhere_in(e, old, new));
        blocks_mut(s, &mut |b| everywhere(b, old, new));
    }
}

fn pattern(p: &mut Pattern, one: &dyn Fn(&mut Ident)) {
    match &mut p.kind {
        PatternKind::Name(n) | PatternKind::Rest(Some(n)) => one(n),
        PatternKind::Variant { args: Some(ps), .. } | PatternKind::Tuple(ps) | PatternKind::List(ps) | PatternKind::Or(ps) => {
            ps.iter_mut().for_each(|p| pattern(p, one));
        }
        PatternKind::Field(_, p) => pattern(p, one),
        PatternKind::As(p, n) => {
            pattern(p, one);
            one(n);
        }
        PatternKind::Dict(ps) => ps.iter_mut().for_each(|p| pattern(&mut p.1, one)),
        _ => {}
    }
}

/// The same in the functions and classes that a statement defines. Methods with such a parameter mean that one.
fn parts_of(s: &mut Stmt, old: &Name, new: &Name) {
    let function = |f: &mut Rc<FuncDef>| {
        let f = Rc::make_mut(f);
        f.params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|d| everywhere_in(d, old, new));
        let own = f.params.iter().any(|p| p.name.name == *old);
        if !own {
            everywhere(&mut f.body, old, new);
        }
    };
    match &mut s.kind {
        StmtKind::Global(names) | StmtKind::Nonlocal(names) => names.iter_mut().filter(|n| n.name == *old).for_each(|n| n.name = new.clone()),
        StmtKind::Func(f) => function(f),
        StmtKind::Class(c) => {
            let c = Rc::make_mut(c);
            c.methods.iter_mut().for_each(function);
            let fields = c.fields.iter_mut().filter_map(|f| f.default.as_mut());
            fields.chain(c.consts.iter_mut().map(|c| &mut c.2)).chain(c.options.iter_mut().map(|o| &mut o.value)).for_each(|e| everywhere_in(e, old, new));
        }
        StmtKind::Enum(c) => Rc::make_mut(c).methods.iter_mut().for_each(function),
        StmtKind::Extend(c) => Rc::make_mut(c).methods.iter_mut().for_each(function),
        _ => {}
    }
}

pub(crate) fn everywhere_in(e: &mut Expr, old: &Name, new: &Name) {
    match &mut e.kind {
        ExprKind::Name(n) if n == old => *n = new.clone(),
        ExprKind::Walrus { name, .. } if name.name == *old => name.name = new.clone(),
        ExprKind::Lambda { params, .. } if params.iter().any(|p| p.name.name == *old) => {
            return params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|d| everywhere_in(d, old, new));
        }
        ExprKind::Lambda { body: LambdaBody::Block(b), .. } => everywhere(Rc::make_mut(b).as_mut_slice(), old, new),
        _ => {}
    }
    parts_mut(e, &mut |e| everywhere_in(e, old, new));
}
