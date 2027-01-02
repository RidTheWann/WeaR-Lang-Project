//! Syntactic questions about function bodies that must be answered before they are checked:
//! which names a block assigns, which it reads from outside, whether it returns a value.

use crate::ast::*;
use crate::map::{HashMap, HashSet};
use crate::marks::Mark;
use crate::source::Span;
use std::rc::Rc;

pub use crate::name::Name;

/// Errors that `except Exception` does not catch.
pub const EXITS: [&str; 4] = ["SystemExit", "KeyboardInterrupt", "CancelledError", "GeneratorExit"];

/// What is asked about all the code of a module. For the library it is found out before, as its functions are only read
/// when a program uses them.
#[derive(Debug, Default)]
pub struct Facts {
    /// See [`changed_fields`].
    pub changed: Vec<Name>,
    /// See [`used_names`].
    pub used: Vec<Name>,
    /// See [`declared_globals`].
    pub globals: Vec<Ident>,
    /// See [`lambda_writes`].
    pub lambda_writes: Vec<Name>,
    /// Which of [`EXITS`] the text names.
    pub exits: Vec<usize>,
}

impl Facts {
    /// `body` are all statements of the module or some more of them, `text` is their text.
    pub fn of(body: &[Stmt], text: &str) -> Facts {
        let mut f = Facts { exits: (0..EXITS.len()).filter(|i| text.contains(EXITS[*i])).collect(), ..Facts::default() };
        f.add(body);
        f
    }

    /// More statements of the same module.
    pub fn add(&mut self, body: &[Stmt]) {
        let (mut changed, mut used) = (HashSet::default(), HashSet::default());
        changed_fields(body, false, &mut changed);
        used_names(body, &mut used);
        for m in body.iter().flat_map(methods) {
            changed_fields(&m.body, &*m.name.name == "__init__", &mut changed);
            used_names(&m.body, &mut used);
        }
        declared_globals(body, &mut self.globals);
        self.changed.extend(changed);
        self.used.extend(used);
        self.lambda_writes.extend(lambda_writes(body));
    }
}

/// The methods of a class, an `enum` or an `extend`.
fn methods(s: &Stmt) -> &[Rc<FuncDef>] {
    match &s.kind {
        StmtKind::Class(c) => &c.methods,
        StmtKind::Enum(e) => &e.methods,
        StmtKind::Extend(e) => &e.methods,
        _ => &[],
    }
}

/// Calls `f` on every direct sub-expression of `e`. Bodies of block lambdas are not entered.
pub fn each_child<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Expr)) {
    children(e, f)
}

/// The same as [`each_child`], made for `f`: for what looks at every expression of a program.
#[inline]
pub fn children<'a>(e: &'a Expr, mut f: impl FnMut(&'a Expr)) {
    match &e.kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::None
        | ExprKind::Name(_) => {}
        ExprKind::FString(parts) => {
            for p in parts {
                match p {
                    FPart::Lit(_) => {}
                    FPart::Expr { expr, .. } => f(expr),
                    FPart::Computed { expr, spec } => {
                        f(expr);
                        f(spec);
                    }
                }
            }
        }
        ExprKind::List(xs) | ExprKind::Tuple(xs) | ExprKind::Set(xs) => xs.iter().for_each(f),
        ExprKind::Dict(kvs) => {
            for (k, v) in kvs {
                if let Some(k) = k {
                    f(k);
                }
                f(v);
            }
        }
        ExprKind::ListComp { elt, clauses } | ExprKind::SetComp { elt, clauses } | ExprKind::GenExp { elt, clauses } => {
            for c in clauses {
                f(clause_child(c));
            }
            f(elt);
        }
        ExprKind::DictComp { key, value, clauses } => {
            for c in clauses {
                f(clause_child(c));
            }
            f(key);
            f(value);
        }
        ExprKind::Unary(_, a) | ExprKind::Not(a) | ExprKind::Unwrap(a) | ExprKind::Star(a) | ExprKind::Await(a) | ExprKind::AsyncIter(a) => f(a),
        ExprKind::Walrus { value, .. } => f(value),
        ExprKind::Binary(_, a, b) | ExprKind::And(a, b) | ExprKind::Or(a, b) | ExprKind::Coalesce(a, b) => {
            f(a);
            f(b);
        }
        ExprKind::Compare(a, rest) => {
            f(a);
            rest.iter().for_each(|(_, b)| f(b));
        }
        ExprKind::Cond { cond, then, other } => {
            f(cond);
            f(then);
            f(other);
        }
        ExprKind::Call { callee, args } => {
            f(callee);
            args.iter().for_each(|a| f(&a.value));
        }
        ExprKind::Attr { obj, .. } => f(obj),
        ExprKind::Index { obj, index } => {
            f(obj);
            f(index);
        }
        ExprKind::Slice { obj, lo, hi, step } => {
            f(obj);
            [lo, hi, step].into_iter().flatten().for_each(|e| f(e));
        }
        ExprKind::Lambda { params, body } => {
            params.iter().filter_map(|p| p.default.as_ref()).for_each(&mut f);
            if let LambdaBody::Expr(b) = body {
                f(b)
            }
        }
    }
}

fn clause_child(c: &CompClause) -> &Expr {
    match c {
        CompClause::For { iter, .. } => iter,
        CompClause::If(e) => e,
    }
}

/// `name` is called somewhere in the expression, as a function or as a method.
pub fn calls_name(e: &Expr, name: &str) -> bool {
    let called = match &e.kind {
        ExprKind::Call { callee, .. } => match &callee.kind {
            ExprKind::Name(n) => &**n == name,
            ExprKind::Attr { name: n, .. } => &*n.name == name,
            _ => false,
        },
        _ => false,
    };
    let mut found = called;
    each_child(e, &mut |c| found = found || calls_name(c, name));
    found
}

/// `name` occurs in the expression, lambdas included.
pub fn mentions(e: &Expr, name: &str) -> bool {
    let mut found = match &e.kind {
        ExprKind::Name(n) => &**n == name,
        ExprKind::Lambda { body: LambdaBody::Block(b), .. } => b.iter().any(|s| mentions_name(s, name)),
        _ => false,
    };
    each_child(e, &mut |c| found = found || mentions(c, name));
    found
}

/// `name` occurs in an expression of the statement, lambdas included.
pub fn mentions_name(s: &Stmt, name: &str) -> bool {
    stmt_exprs(s).any(|e| mentions(e, name))
        || child_blocks(s).flatten().any(|s| mentions_name(s, name))
        || matches!(&s.kind, StmtKind::Func(f) if f.body.iter().any(|s| mentions_name(s, name)))
}

/// Some expression in the function is one of these names, also in functions and lambdas inside it. Much quicker than
/// [`free_names`] and [`unbound_names`], which find none of them otherwise.
pub fn mentions_any(params: &[Param], body: &Block, names: &[Name]) -> bool {
    fn block(b: &Block, names: &[Name]) -> bool {
        b.iter().any(|s| match &s.kind {
            StmtKind::Func(f) => mentions_any(&f.params, &f.body, names),
            _ => stmt_exprs(s).any(|e| expr(e, names)) || child_blocks(s).any(|b| block(b, names)),
        })
    }
    fn expr(e: &Expr, names: &[Name]) -> bool {
        match &e.kind {
            ExprKind::Name(n) => names.contains(n),
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } if block(b, names) => true,
            _ => {
                let mut found = false;
                each_child(e, &mut |c| found = found || expr(c, names));
                found
            }
        }
    }
    params.iter().filter_map(|p| p.default.as_ref()).any(|d| expr(d, names)) || block(body, names)
}

/// Direct child blocks of a statement (not those of nested functions).
#[inline]
pub fn child_blocks(s: &Stmt) -> Blocks<'_> {
    Blocks { of: &s.kind, at: 0 }
}

pub struct Blocks<'a> {
    of: &'a StmtKind,
    at: usize,
}

impl Blocks<'_> {
    pub fn is_empty(mut self) -> bool {
        self.next().is_none()
    }
}

impl<'a> Iterator for Blocks<'a> {
    type Item = &'a Block;

    fn next(&mut self) -> Option<&'a Block> {
        let at = self.at;
        self.at += 1;
        match self.of {
            StmtKind::If { branches, orelse } => match branches.get(at) {
                Some(b) => Some(&b.1),
                None => orelse.as_ref().filter(|_| at == branches.len()),
            },
            StmtKind::While { body, orelse, .. } | StmtKind::For { body, orelse, .. } => match at {
                0 => Some(body),
                1 => orelse.as_ref(),
                _ => None,
            },
            StmtKind::Match { arms, .. } => Some(&arms.get(at)?.body),
            StmtKind::Try { body, handlers, orelse, finally } => match at {
                0 => Some(body),
                _ if at <= handlers.len() => Some(&handlers[at - 1].body),
                _ => orelse.iter().chain(finally).nth(at - 1 - handlers.len()),
            },
            _ => None,
        }
    }

    /// For `for_each`: all at once, with a single look at the statement.
    #[inline]
    fn fold<B, F: FnMut(B, &'a Block) -> B>(mut self, init: B, mut f: F) -> B {
        let mut sum = init;
        if self.at > 0 {
            while let Some(b) = self.next() {
                sum = f(sum, b);
            }
            return sum;
        }
        match self.of {
            StmtKind::If { branches, orelse } => {
                for b in branches {
                    sum = f(sum, &b.1);
                }
                orelse.iter().fold(sum, f)
            }
            StmtKind::While { body, orelse, .. } | StmtKind::For { body, orelse, .. } => {
                sum = f(sum, body);
                orelse.iter().fold(sum, f)
            }
            StmtKind::Match { arms, .. } => arms.iter().fold(sum, |sum, a| f(sum, &a.body)),
            StmtKind::Try { body, handlers, orelse, finally } => {
                sum = f(sum, body);
                for h in handlers {
                    sum = f(sum, &h.body);
                }
                orelse.iter().chain(finally).fold(sum, f)
            }
            _ => sum,
        }
    }
}

/// Expressions that belong directly to a statement.
#[inline]
pub fn stmt_exprs(s: &Stmt) -> Exprs<'_> {
    let more = match &s.kind {
        StmtKind::Match { arms, .. } => {
            let mut v = vec![];
            for a in arms {
                a.patterns.iter().for_each(|p| pattern_values(p, &mut v));
                v.extend(&a.guard);
            }
            v
        }
        _ => vec![],
    };
    Exprs { of: &s.kind, at: 0, more }
}

pub struct Exprs<'a> {
    of: &'a StmtKind,
    at: usize,
    /// For `match`: the values in the patterns, and the guards.
    more: Vec<&'a Expr>,
}

impl<'a> Iterator for Exprs<'a> {
    type Item = &'a Expr;

    fn next(&mut self) -> Option<&'a Expr> {
        let at = self.at;
        self.at += 1;
        let of_two = |a: &'a Expr, b: Option<&'a Expr>| match at {
            0 => Some(a),
            1 => b,
            _ => None,
        };
        match self.of {
            StmtKind::Expr(e) | StmtKind::Del(e) | StmtKind::YieldFrom(e) => of_two(e, None),
            StmtKind::Decl { target, value, .. } => of_two(target, value.as_ref()),
            StmtKind::Assign { targets, value } => targets.get(at).or((at == targets.len()).then_some(value)),
            StmtKind::AugAssign { target, value, .. } => of_two(target, Some(value)),
            StmtKind::If { branches, .. } => Some(&branches.get(at)?.0),
            StmtKind::While { cond, .. } => of_two(cond, None),
            StmtKind::For { iter, .. } => of_two(iter, None),
            StmtKind::Match { subject, .. } => match at {
                0 => Some(subject),
                _ => self.more.get(at - 1).copied(),
            },
            StmtKind::Return(e) | StmtKind::Yield(e) => of_two(e.as_ref()?, None),
            // There is no cause without an error.
            StmtKind::Raise(e, cause) => of_two(e.as_ref()?, cause.as_ref()),
            StmtKind::Assert { cond, msg } => of_two(cond, msg.as_ref()),
            _ => None,
        }
    }

    /// For `for_each`: all at once, with a single look at the statement.
    #[inline]
    fn fold<B, F: FnMut(B, &'a Expr) -> B>(mut self, init: B, mut f: F) -> B {
        let mut sum = init;
        if self.at > 0 {
            while let Some(e) = self.next() {
                sum = f(sum, e);
            }
            return sum;
        }
        let (first, second) = match self.of {
            StmtKind::Expr(e) | StmtKind::Del(e) | StmtKind::YieldFrom(e) | StmtKind::While { cond: e, .. } | StmtKind::For { iter: e, .. } => (e, None),
            StmtKind::Decl { target, value, .. } => (target, value.as_ref()),
            StmtKind::Assign { targets, value } => {
                for t in targets {
                    sum = f(sum, t);
                }
                (value, None)
            }
            StmtKind::AugAssign { target, value, .. } => (target, Some(value)),
            StmtKind::If { branches, .. } => return branches.iter().fold(sum, |sum, b| f(sum, &b.0)),
            StmtKind::Match { subject, .. } => {
                sum = f(sum, subject);
                return self.more.iter().fold(sum, |sum, e| f(sum, e));
            }
            StmtKind::Return(Some(e)) | StmtKind::Yield(Some(e)) => (e, None),
            StmtKind::Raise(Some(e), cause) => (e, cause.as_ref()),
            StmtKind::Assert { cond, msg } => (cond, msg.as_ref()),
            _ => return sum,
        };
        sum = f(sum, first);
        match second {
            Some(e) => f(sum, e),
            None => sum,
        }
    }
}

/// Whether `await` occurs, outside functions inside.
pub fn awaits(body: &[Stmt]) -> bool {
    fn in_expr(e: &Expr) -> bool {
        if matches!(e.kind, ExprKind::Await(_) | ExprKind::AsyncIter(_)) {
            return true;
        }
        if matches!(e.kind, ExprKind::Lambda { .. }) {
            return false;
        }
        let mut found = false;
        each_child(e, &mut |x| found |= in_expr(x));
        found
    }
    body.iter().any(|s| !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) && (stmt_exprs(s).any(in_expr) || child_blocks(s).any(|b| awaits(b))))
}

/// `return <value>` occurs in the body (nested functions excluded).
pub fn returns_value(b: &Block) -> bool {
    b.iter().any(|s| {
        matches!(s.kind, StmtKind::Return(Some(_))) || child_blocks(s).any(returns_value)
    })
}

/// `yield` occurs in the body (nested functions excluded): the function is a generator.
pub fn yields(b: &Block) -> bool {
    first_yield(b).is_some()
}

pub fn first_yield(b: &Block) -> Option<Span> {
    b.iter().find_map(|s| match s.kind {
        StmtKind::Yield(_) | StmtKind::YieldFrom(_) => Some(s.span),
        _ => child_blocks(s).find_map(first_yield),
    })
}

/// The body has a `try` or a `with`: there may be something to do when a generator is left half way.
pub fn cleans_up(b: &Block) -> bool {
    b.iter().any(|s| matches!(s.kind, StmtKind::Try { .. }) || child_blocks(s).any(cleans_up))
}

/// The body can end an iteration the way Python does: with `raise StopIteration`, or with a `next`
/// that raises it.
pub fn stops(b: &Block) -> bool {
    fn expr(e: &Expr) -> bool {
        let mut found = match &e.kind {
            ExprKind::Name(n) => &**n == "StopIteration",
            ExprKind::Call { callee, args } => args.len() == 1 && matches!(&callee.kind, ExprKind::Name(n) if &**n == "next"),
            _ => false,
        };
        each_child(e, &mut |x| found |= expr(x));
        found
    }
    b.iter().any(|s| stmt_exprs(s).any(expr) || child_blocks(s).any(stops))
}

/// `return none` occurs next to other `return <value>`: the result is optional.
pub fn returns_none(b: &Block) -> bool {
    mixed_none(b, &|s| match s {
        StmtKind::Return(Some(e)) => Some(matches!(e.kind, ExprKind::None)),
        _ => None,
    })
}

/// The same for the elements of a generator.
pub fn yields_none(b: &Block) -> bool {
    mixed_none(b, &|s| match s {
        StmtKind::Yield(Some(e)) => Some(matches!(e.kind, ExprKind::None)),
        StmtKind::Yield(None) => Some(true),
        StmtKind::YieldFrom(_) => Some(false),
        _ => None,
    })
}

/// `is_none` finds both statements with `none` and statements with something else.
fn mixed_none(b: &Block, is_none: &dyn Fn(&StmtKind) -> Option<bool>) -> bool {
    fn count(b: &Block, is_none: &dyn Fn(&StmtKind) -> Option<bool>, n: &mut (u32, u32)) {
        for s in b {
            match is_none(&s.kind) {
                Some(true) => n.0 += 1,
                Some(false) => n.1 += 1,
                None => {}
            }
            child_blocks(s).for_each(|b| count(b, is_none, n));
        }
    }
    let mut n = (0, 0);
    count(b, is_none, &mut n);
    n.0 > 0 && n.1 > 0
}

/// Names bound by an assignment target.
pub fn target_names(t: &Expr, out: &mut Vec<(Name, Span)>) {
    each_target(t, &mut |n, span| out.push((n, span)));
}

/// Calls `f` with every name that an assignment target binds.
pub fn each_target(t: &Expr, f: &mut dyn FnMut(Name, Span)) {
    match &t.kind {
        ExprKind::Name(n) => f(*n, t.span),
        ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| each_target(t, f)),
        ExprKind::Star(t) => each_target(t, f),
        _ => {}
    }
}

/// Names that `:=` binds somewhere in an expression, lambdas excluded.
pub fn walrus_names(e: &Expr, out: &mut Vec<(Name, Span)>) {
    match &e.kind {
        ExprKind::Lambda { .. } => return,
        ExprKind::Walrus { name, .. } => out.push((name.name.clone(), name.span)),
        _ => {}
    }
    each_child(e, &mut |c| walrus_names(c, out));
}

/// The names that the blocks around some place define, the innermost last. A function has so few of them that looking
/// through the list is quicker than any table.
#[derive(Default)]
struct Scopes(Vec<Name>);

impl Scopes {
    fn has(&self, n: Name) -> bool {
        self.0.contains(&n)
    }

    fn add(&mut self, n: Name) {
        self.0.push(n);
    }

    /// The names of a target are known from here on.
    fn targets(&mut self, t: &Expr) {
        each_target(t, &mut |n, _| self.0.push(n));
    }
}

/// Names that plain assignments create at function level, with the place of the first one.
/// `outer` holds block-scoped names already visible (parameters).
pub fn plain_locals(body: &Block, outer: &[Name], top_level: bool) -> HashMap<Name, Span> {
    locals(body, outer, top_level, true)
}

/// The same for the code of a function.
pub fn function_locals(body: &Code, params: &[Name]) -> HashMap<Name, Span> {
    locals(body, params, false, body.marks().own.has(Mark::WALRUS))
}

fn locals(body: &Block, outer: &[Name], top_level: bool, walrus: bool) -> HashMap<Name, Span> {
    let mut w = Locals { scopes: Scopes(outer.to_vec()), found: HashMap::default(), globals: vec![], walrus };
    w.block(body, top_level);
    for g in &w.globals {
        w.found.remove(g);
    }
    w.found
}

struct Locals {
    scopes: Scopes,
    found: HashMap<Name, Span>,
    globals: Vec<Name>,
    /// There may be a `:=` in an expression.
    walrus: bool,
}

impl Locals {
    fn plain(&mut self, target: &Expr) {
        each_target(target, &mut |n, span| self.name(n, span));
    }

    fn name(&mut self, n: Name, span: Span) {
        if !self.scopes.has(n) {
            self.found.entry(n).or_insert(span);
        }
    }

    fn walrus(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Lambda { .. } => return,
            ExprKind::Walrus { name, .. } => self.name(name.name, name.span),
            _ => {}
        }
        children(e, |c| self.walrus(c));
    }

    /// A block with names of its own.
    fn inner(&mut self, names: impl FnOnce(&mut Scopes), b: &Block) {
        let outer = self.scopes.0.len();
        names(&mut self.scopes);
        self.block(b, false);
        self.scopes.0.truncate(outer);
    }

    fn block(&mut self, b: &Block, top: bool) {
        let outer = self.scopes.0.len();
        for s in b {
            if self.walrus {
                stmt_exprs(s).for_each(|e| self.walrus(e));
            }
            match &s.kind {
                StmtKind::Decl { kind: DeclKind::Bare, target, .. } => self.plain(target),
                StmtKind::Decl { target, .. } if top => self.plain(target),
                StmtKind::Decl { target, .. } => self.scopes.targets(target),
                StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| self.plain(t)),
                StmtKind::Global(names) => self.globals.extend(names.iter().map(|n| n.name)),
                StmtKind::For { target, body, orelse, .. } => {
                    self.inner(|s| s.targets(target), body);
                    orelse.iter().for_each(|b| self.block(b, false));
                }
                StmtKind::Match { arms, .. } => {
                    for a in arms {
                        self.inner(|s| a.patterns.iter().for_each(|p| pattern_names(p, &mut s.0)), &a.body);
                    }
                }
                StmtKind::Try { body, handlers, orelse, finally } => {
                    self.block(body, false);
                    orelse.iter().for_each(|b| self.block(b, false));
                    for h in handlers {
                        self.inner(|s| s.0.extend(h.name.iter().map(|n| n.name)), &h.body);
                    }
                    if let Some(f) = finally {
                        self.block(f, false)
                    }
                }
                _ => child_blocks(s).for_each(|b| self.block(b, false)),
            }
        }
        self.scopes.0.truncate(outer);
    }
}

pub fn pattern_names(p: &Pattern, out: &mut Vec<Name>) {
    match &p.kind {
        PatternKind::Name(n) | PatternKind::Rest(Some(n)) => out.push(n.name.clone()),
        PatternKind::Variant { args: Some(ps), .. } | PatternKind::Tuple(ps) | PatternKind::List(ps) | PatternKind::Or(ps) => {
            ps.iter().for_each(|p| pattern_names(p, out))
        }
        PatternKind::Field(_, p) => pattern_names(p, out),
        PatternKind::As(p, n) => {
            pattern_names(p, out);
            out.push(n.name.clone());
        }
        PatternKind::Dict(ps) => ps.iter().for_each(|p| pattern_names(&p.1, out)),
        _ => {}
    }
}

/// `Config.LIMIT` in `case Config.LIMIT:`
pub fn pattern_values<'p>(p: &'p Pattern, out: &mut Vec<&'p Expr>) {
    match &p.kind {
        PatternKind::Variant { value: Some(e), .. } => out.push(e),
        PatternKind::Variant { args: Some(ps), .. } | PatternKind::Tuple(ps) | PatternKind::List(ps) | PatternKind::Or(ps) => {
            ps.iter().for_each(|p| pattern_values(p, out))
        }
        PatternKind::Field(_, p) | PatternKind::As(p, _) => pattern_values(p, out),
        PatternKind::Dict(ps) => ps.iter().for_each(|p| pattern_values(&p.1, out)),
        _ => {}
    }
}

/// What happens to names and paths inside a piece of code. Used to forget narrowed types before
/// a loop, and to know which variables closures may change behind our back.
#[derive(Default)]
pub struct Writes {
    /// How many times each name is assigned (declarations included).
    pub names: HashMap<Name, u32>,
    /// How often a `for` does this.
    pub loops: HashMap<Name, u32>,
    /// Names assigned inside nested functions and generator expressions.
    pub in_closures: HashSet<Name>,
    /// How many times each name is assigned inside generator expressions.
    pub in_generators: HashMap<Name, u32>,
    /// A field or element is assigned, or something is called.
    pub fields: bool,
    /// Names of the fields that are assigned.
    pub attrs: HashSet<Name>,
    /// Names compared with none.
    pub none_tests: HashSet<Name>,
    /// Names that are conditions by themselves.
    pub conditions: HashSet<Name>,
    /// Names whose value `del` takes away.
    pub dels: HashSet<Name>,
    inside_generator: bool,
    /// Nothing but a call is of interest in the expressions.
    only_calls: bool,
}

impl Writes {
    /// `only_calls`: the code has no expression with [`Mark::TESTS`].
    pub(crate) fn of(b: &Block, only_calls: bool) -> Writes {
        let mut w = Writes { only_calls, ..Writes::default() };
        writes_block(b, &mut w, false);
        w
    }

    /// Adds those of a function inside.
    fn inner(&mut self, f: &Writes) {
        for (n, times) in &f.names {
            *self.names.entry(*n).or_insert(0) += times;
            self.in_closures.insert(*n);
        }
        f.loops.iter().for_each(|(n, times)| *self.loops.entry(*n).or_insert(0) += times);
        f.in_generators.iter().for_each(|(n, times)| *self.in_generators.entry(*n).or_insert(0) += times);
        self.in_closures.extend(&f.in_closures);
        self.fields |= f.fields;
        self.attrs.extend(&f.attrs);
        self.none_tests.extend(&f.none_tests);
        self.conditions.extend(&f.conditions);
    }
}

pub fn writes(b: &Block) -> Writes {
    Writes::of(b, false)
}

fn has_call(e: &Expr) -> bool {
    let mut found = matches!(e.kind, ExprKind::Call { .. } | ExprKind::Await(_) | ExprKind::AsyncIter(_));
    if !found {
        children(e, |c| found = found || has_call(c));
    }
    found
}

fn note_write(t: &Expr, w: &mut Writes, nested: bool) {
    each_target(t, &mut |n, _| {
        *w.names.entry(n).or_insert(0) += 1;
        if nested {
            w.in_closures.insert(n);
        }
    });
    if !matches!(t.kind, ExprKind::Name(_)) {
        w.fields = true;
        note_attrs(t, w);
    }
}

fn note_attrs(t: &Expr, w: &mut Writes) {
    match &t.kind {
        ExprKind::Attr { name, .. } => drop(w.attrs.insert(name.name.clone())),
        ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| note_attrs(t, w)),
        ExprKind::Star(t) => note_attrs(t, w),
        _ => {}
    }
}

fn conditions(e: &Expr, w: &mut Writes) {
    if let ExprKind::Name(n) = &e.kind {
        w.conditions.insert(n.clone());
    }
}

fn writes_block(b: &Block, w: &mut Writes, nested: bool) {
    for s in b {
        match &s.kind {
            StmtKind::If { branches, .. } => branches.iter().for_each(|b| conditions(&b.0, w)),
            StmtKind::While { cond, .. } => conditions(cond, w),
            StmtKind::Decl { target, .. } => note_write(target, w, nested),
            StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| note_write(t, w, nested)),
            StmtKind::AugAssign { target, .. } => note_write(target, w, nested),
            StmtKind::For { target, .. } => {
                if let ExprKind::Name(n) = &target.kind {
                    *w.loops.entry(n.clone()).or_insert(0) += 1;
                }
                note_write(target, w, nested)
            }
            // The code of a lambda in a generator expression counts differently.
            StmtKind::Func(f) if w.inside_generator => writes_block(&f.body, w, true),
            StmtKind::Func(f) => w.inner(f.body.writes()),
            StmtKind::Del(Expr { kind: ExprKind::Name(n), .. }) if !nested => drop(w.dels.insert(n.clone())),
            _ => {}
        }
        if !w.only_calls {
            stmt_exprs(s).for_each(|e| writes_in(e, w, nested));
        } else if !w.fields {
            w.fields = stmt_exprs(s).any(has_call);
        }
        child_blocks(s).for_each(|b| writes_block(b, w, nested));
    }
}

pub fn writes_expr(e: &Expr, w: &mut Writes) {
    writes_in(e, w, false);
}

fn writes_in(e: &Expr, w: &mut Writes, nested: bool) {
    let mut nested = nested;
    match &e.kind {
        ExprKind::Call { .. } | ExprKind::Await(_) | ExprKind::AsyncIter(_) => w.fields = true,
        ExprKind::GenExp { .. } => {
            let mut names = vec![];
            walrus_names(e, &mut names);
            for (n, _) in names {
                w.in_closures.insert(n.clone());
                if !w.inside_generator {
                    *w.in_generators.entry(n).or_insert(0) += 1;
                }
            }
            let outer = std::mem::replace(&mut w.inside_generator, true);
            children(e, |c| writes_in(c, w, nested));
            w.inside_generator = outer;
            return;
        }
        ExprKind::Compare(a, rest) => {
            if let (ExprKind::Name(n), [(_, Expr { kind: ExprKind::None, .. })]) = (&a.kind, &rest[..]) {
                w.none_tests.insert(n.clone());
            }
        }
        ExprKind::Cond { cond, .. } => conditions(cond, w),
        ExprKind::And(a, b) | ExprKind::Or(a, b) => [a, b].into_iter().for_each(|e| conditions(e, w)),
        ExprKind::Not(a) => conditions(a, w),
        ExprKind::Walrus { name, .. } => {
            *w.names.entry(name.name.clone()).or_insert(0) += 1;
            if nested {
                w.in_closures.insert(name.name.clone());
            }
        }
        ExprKind::Lambda { body, .. } => {
            if let LambdaBody::Block(b) = body {
                writes_block(b, w, true);
            }
            nested = true;
        }
        _ => {}
    }
    children(e, |c| writes_in(c, w, nested));
}

/// Names of the fields that this code may change. What `__init__` gives to its own `self` is not
/// among them: that is the first value.
pub fn changed_fields(b: &[Stmt], init: bool, out: &mut HashSet<Name>) {
    fn target(t: &Expr, init: bool, out: &mut HashSet<Name>) {
        match &t.kind {
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| target(t, init, out)),
            ExprKind::Attr { obj, name, .. } => {
                let own = init && matches!(&obj.kind, ExprKind::Name(n) if &**n == "self");
                if !own && !out.contains(&name.name) {
                    out.insert(name.name.clone());
                }
            }
            _ => {}
        }
    }
    fn expr(e: &Expr, init: bool, out: &mut HashSet<Name>) {
        match &e.kind {
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => changed_fields(b, false, out),
            // `obj.__init__()` gives everything a new value.
            ExprKind::Attr { name, .. } if !init && &*name.name == "__init__" => {
                out.insert(name.name.clone());
            }
            _ => {}
        }
        children(e, |c| expr(c, init, out));
    }
    for s in b {
        match &s.kind {
            StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| target(t, init, out)),
            StmtKind::Decl { target: t, .. } | StmtKind::AugAssign { target: t, .. } | StmtKind::For { target: t, .. } => {
                target(t, init, out)
            }
            StmtKind::Func(f) if f.body.marks().has(Mark::ATTR) => changed_fields(&f.body, false, out),
            _ => {}
        }
        stmt_exprs(s).for_each(|e| expr(e, init, out));
        child_blocks(s).for_each(|b| changed_fields(b, init, out));
    }
}

/// Names in this code that may stand for a class that gets an object: all but those in tests.
/// Every use of `name` is `**name` in a call.
pub fn only_handed_on(b: &Block, name: &Name) -> bool {
    fn expr(e: &Expr, name: &Name) -> bool {
        let handed = |e: &Expr| matches!(&e.kind, ExprKind::Name(n) if n == name);
        match &e.kind {
            ExprKind::Name(n) => n != name,
            ExprKind::Call { callee, args } => {
                let own = |a: &Arg| a.name.as_ref().is_some_and(|n| &*n.name == "**") && handed(&a.value);
                expr(callee, name) && args.iter().all(|a| own(a) || expr(&a.value, name))
            }
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => only_handed_on(b, name),
            _ => {
                let mut ok = true;
                each_child(e, &mut |c| ok &= expr(c, name));
                ok
            }
        }
    }
    b.iter().all(|s| {
        let inner = match &s.kind {
            StmtKind::Func(f) => only_handed_on(&f.body, name),
            StmtKind::Class(_) | StmtKind::Enum(_) => false,
            _ => true,
        };
        inner && stmt_exprs(s).all(|e| expr(e, name)) && child_blocks(s).all(|b| only_handed_on(b, name))
    })
}

pub fn used_names(b: &[Stmt], out: &mut HashSet<Name>) {
    fn expr(e: &Expr, out: &mut HashSet<Name>) {
        match &e.kind {
            ExprKind::Name(n) if !out.contains(n) => drop(out.insert(n.clone())),
            ExprKind::Attr { name, .. } if !out.contains(&name.name) => drop(out.insert(name.name.clone())),
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => used_names(b, out),
            ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Name(n) if matches!(&**n, "isinstance" | "issubclass")) => {
                return args.iter().take(1).for_each(|a| expr(&a.value, out));
            }
            _ => {}
        }
        each_child(e, &mut |c| expr(c, out));
    }
    for s in b {
        if let StmtKind::Func(f) = &s.kind {
            used_names(&f.body, out);
        }
        stmt_exprs(s).for_each(|e| expr(e, out));
        child_blocks(s).for_each(|b| used_names(b, out));
    }
}

/// Names assigned inside the lambdas of top-level code; those assign the module's variables.
pub fn lambda_writes(b: &[Stmt]) -> HashSet<Name> {
    fn blocks(b: &[Stmt], w: &mut Writes) {
        for s in b {
            stmt_exprs(s).for_each(|e| lambdas(e, w));
            child_blocks(s).for_each(|b| blocks(b, w));
        }
    }
    fn lambdas(e: &Expr, w: &mut Writes) {
        match &e.kind {
            ExprKind::Lambda { .. } => writes_expr(e, w),
            _ => each_child(e, &mut |c| lambdas(c, w)),
        }
    }
    let mut w = Writes::default();
    blocks(b, &mut w);
    w.in_closures
}

/// Names a function reads or writes that it does not define itself.
pub fn free_names(params: &[Param], body: &Block) -> HashSet<Name> {
    free(|w| w.function(params, body))
}

/// The same for an expression.
pub fn free_in_expr(e: &Expr) -> HashSet<Name> {
    free(|w| w.expr(e))
}

/// The same for a lambda.
pub fn free_in_lambda(params: &[Param], body: &LambdaBody) -> HashSet<Name> {
    free(|w| w.lambda(params, body))
}

/// The same for a comprehension.
pub fn free_in_comp(elt: &Expr, clauses: &[CompClause]) -> HashSet<Name> {
    free(|w| w.clauses(clauses, &[elt]))
}

/// Names in a function body that nothing inside it defines, with the place of the first use.
pub fn unbound_names(params: &[Param], body: &Block) -> Vec<(Name, Span)> {
    unbound(|w| w.function(params, body))
}

/// The same for a lambda with an expression.
pub fn unbound_in_expr(params: &[Param], e: &Expr) -> Vec<(Name, Span)> {
    unbound(|w| {
        w.scopes.0.extend(params.iter().map(|p| p.name.name));
        w.expr(e);
    })
}

fn free(f: impl FnOnce(&mut Free)) -> HashSet<Name> {
    let mut all = HashSet::default();
    let mut found = |n, _| {
        all.insert(n);
    };
    f(&mut Free { scopes: Scopes::default(), own_plain: false, found: &mut found });
    all
}

fn unbound(f: impl FnOnce(&mut Free)) -> Vec<(Name, Span)> {
    let mut at: HashMap<Name, Span> = HashMap::default();
    let mut found = |n, span: Option<Span>| {
        if let Some(span) = span {
            at.entry(n).or_insert(span);
        }
    };
    f(&mut Free { scopes: Scopes::default(), own_plain: true, found: &mut found });
    let mut v: Vec<(Name, Span)> = at.into_iter().collect();
    v.sort_by_key(|n| n.1);
    v
}

struct Free<'f> {
    scopes: Scopes,
    /// Plain assignments create variables of the function they are in.
    own_plain: bool,
    /// Gets every name that is not defined around its use, with the place if it is read there.
    found: &'f mut dyn FnMut(Name, Option<Span>),
}

impl Free<'_> {
    fn use_name(&mut self, n: Name, at: Option<Span>) {
        if !self.scopes.has(n) {
            (self.found)(n, at);
        }
    }

    /// Runs `f`; names that it defines are gone again behind it.
    fn inside(&mut self, f: impl FnOnce(&mut Self)) {
        let outer = self.scopes.0.len();
        f(self);
        self.scopes.0.truncate(outer);
    }

    fn function(&mut self, params: &[Param], body: &Block) {
        params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| self.expr(d));
        let mut ps: Vec<Name> = params.iter().map(|p| p.name.name).collect();
        let assigned = plain_locals(body, &ps, false).into_keys();
        if self.own_plain {
            ps.extend(assigned);
            let mut out = vec![];
            declared_globals(body, &mut out);
            ps.extend(out.into_iter().map(|i| i.name));
        } else {
            // A plain assignment to a name of the enclosing function changes that variable, so assigned
            // names count as free too; the caller decides whether they exist outside.
            assigned.for_each(|n| self.use_name(n, None));
        }
        self.inside(|w| {
            w.scopes.0.extend(ps);
            w.block(body);
        });
    }

    fn block(&mut self, b: &Block) {
        self.inside(|w| w.statements(b));
    }

    fn statements(&mut self, b: &Block) {
        for s in b {
            if let StmtKind::Func(f) = &s.kind {
                self.scopes.add(f.name.name);
            }
        }
        for s in b {
            match &s.kind {
                StmtKind::Func(f) => self.function(&f.params, &f.body),
                StmtKind::Decl { kind, target, value, .. } => {
                    value.iter().for_each(|v| self.expr(v));
                    if *kind == DeclKind::Bare {
                        self.expr(target);
                    } else {
                        self.scopes.targets(target);
                    }
                }
                StmtKind::For { target, iter, body, orelse } => {
                    self.expr(iter);
                    self.inside(|w| {
                        w.scopes.targets(target);
                        w.block(body);
                    });
                    orelse.iter().for_each(|b| self.block(b));
                }
                StmtKind::Match { subject, arms } => {
                    self.expr(subject);
                    for a in arms {
                        self.inside(|w| {
                            a.patterns.iter().for_each(|p| pattern_names(p, &mut w.scopes.0));
                            let mut values = vec![];
                            a.patterns.iter().for_each(|p| pattern_values(p, &mut values));
                            values.into_iter().chain(&a.guard).for_each(|g| w.expr(g));
                            w.block(&a.body);
                        });
                    }
                }
                StmtKind::Try { body, handlers, orelse, finally } => {
                    self.block(body);
                    orelse.iter().for_each(|b| self.block(b));
                    for h in handlers {
                        self.inside(|w| {
                            w.scopes.0.extend(h.name.iter().map(|n| n.name));
                            w.block(&h.body);
                        });
                    }
                    finally.iter().for_each(|f| self.block(f));
                }
                _ => {
                    stmt_exprs(s).for_each(|e| self.expr(e));
                    child_blocks(s).for_each(|b| self.block(b));
                }
            }
        }
    }

    fn lambda(&mut self, params: &[Param], body: &LambdaBody) {
        match body {
            LambdaBody::Block(b) => self.function(params, b),
            LambdaBody::Expr(b) => {
                params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| self.expr(d));
                self.inside(|w| {
                    w.scopes.0.extend(params.iter().map(|p| p.name.name));
                    w.expr(b);
                });
            }
        }
    }

    fn clauses(&mut self, clauses: &[CompClause], parts: &[&Expr]) {
        self.inside(|w| {
            for c in clauses {
                match c {
                    CompClause::For { target, iter } => {
                        w.expr(iter);
                        w.scopes.targets(target);
                    }
                    CompClause::If(c) => w.expr(c),
                }
            }
            parts.iter().for_each(|p| w.expr(p));
        });
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(n) => self.use_name(*n, Some(e.span)),
            ExprKind::Lambda { params, body } => self.lambda(params, body),
            ExprKind::Walrus { name, value } => {
                self.expr(value);
                self.use_name(name.name, None);
            }
            ExprKind::ListComp { elt, clauses } | ExprKind::SetComp { elt, clauses } | ExprKind::GenExp { elt, clauses } => {
                self.clauses(clauses, &[elt])
            }
            ExprKind::DictComp { key, value, clauses } => self.clauses(clauses, &[key, value]),
            _ => each_child(e, &mut |c| self.expr(c)),
        }
    }
}

/// All `global` declarations in nested functions of a block, and in the methods of its classes.
pub fn declared_globals(b: &[Stmt], out: &mut Vec<Ident>) {
    let func = |f: &FuncDef, out: &mut Vec<Ident>| {
        if f.body.marks().has(Mark::GLOBAL) {
            declared_globals(&f.body, out);
        }
    };
    for s in b {
        match &s.kind {
            StmtKind::Global(names) => out.extend(names.iter().cloned()),
            StmtKind::Func(f) => func(f, out),
            _ => methods(s).iter().for_each(|m| func(m, out)),
        }
        stmt_exprs(s).for_each(|e| globals_in_expr(e, out));
        child_blocks(s).for_each(|b| declared_globals(b, out));
    }
}

fn globals_in_expr(e: &Expr, out: &mut Vec<Ident>) {
    if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &e.kind {
        declared_globals(b, out);
    }
    each_child(e, &mut |c| globals_in_expr(c, out));
}

/// Fields introduced by `self.name = ...` in `__init__`, in order.
pub fn init_fields<'a>(b: &'a [Stmt], out: &mut Vec<(Name, Span, Option<&'a TypeExpr>)>) {
    fn target<'a>(t: &'a Expr, ty: Option<&'a TypeExpr>, out: &mut Vec<(Name, Span, Option<&'a TypeExpr>)>) {
        match &t.kind {
            ExprKind::Attr { obj, name, .. } if is_self(obj) => {
                match out.iter_mut().find(|f| f.0 == name.name) {
                    Some(f) => f.2 = f.2.or(ty),
                    None => out.push((name.name.clone(), name.span, ty)),
                }
            }
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| target(t, None, out)),
            ExprKind::Star(t) => target(t, None, out),
            _ => {}
        }
    }
    for s in b {
        match &s.kind {
            StmtKind::Decl { target: t, ty, .. } => target(t, ty.as_ref(), out),
            StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| target(t, None, out)),
            _ => {}
        }
        for b in child_blocks(s) {
            init_fields(b, out);
        }
    }
}

/// `self`, or `object(self)` as `decorate::set_attributes` writes it
fn is_self(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Name(n) => &**n == "self",
        ExprKind::Call { callee, args } => matches!(&callee.kind, ExprKind::Name(n) if &**n == "object") && args.len() == 1 && is_self(&args[0].value),
        _ => false,
    }
}

/// Fields of `self` that have a value whenever the code gets to its end. `None`: it never does.
pub fn sure_fields(b: &[Stmt]) -> Option<Vec<Name>> {
    let mut out = vec![];
    for s in b {
        match &s.kind {
            StmtKind::Raise(..) | StmtKind::Return(_) => return None,
            StmtKind::If { branches, orelse } => {
                let mut ends: Vec<Vec<Name>> = branches.iter().filter_map(|b| sure_fields(&b.1)).collect();
                ends.extend(match orelse {
                    Some(b) => sure_fields(b),
                    None => Some(vec![]),
                });
                let first = ends.pop()?;
                out.extend(first.into_iter().filter(|n| ends.iter().all(|e| e.contains(n))));
            }
            _ if child_blocks(s).is_empty() => {
                let mut names = vec![];
                init_fields(std::slice::from_ref(s), &mut names);
                out.extend(names.into_iter().map(|n| n.0));
            }
            _ => {}
        }
    }
    Some(out)
}

/// Methods called as `self.name()` or `super().name()` in the code. True: with `super()`.
pub fn self_calls(b: &Block, out: &mut Vec<(Name, bool)>) {
    fn expr(e: &Expr, out: &mut Vec<(Name, bool)>) {
        if let ExprKind::Call { callee, .. } = &e.kind {
            if let ExprKind::Attr { obj, name, .. } = &callee.kind {
                let above = matches!(&obj.kind, ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "super"));
                if above || matches!(&obj.kind, ExprKind::Name(n) if &**n == "self") {
                    out.push((name.name.clone(), above));
                }
            }
        }
        each_child(e, &mut |c| expr(c, out));
    }
    for s in b {
        stmt_exprs(s).for_each(|e| expr(e, out));
        child_blocks(s).for_each(|b| self_calls(b, out));
    }
}

/// `_init_`, `__int__(self, n)`: a method that was meant to be `__init__`.
pub fn meant_as_init(f: &FuncDef) -> bool {
    let n = &*f.name.name;
    let like = n.starts_with('_') && n.ends_with('_') && matches!(n.trim_matches('_'), "init" | "int" | "inti" | "intit" | "innit");
    // `__int__(self)` is what `int(x)` calls.
    like && n != "__init__" && (f.params.len() > 1 || n != "__int__")
}

/// Edit distance where swapping two neighbours counts as one edit, for "did you mean".
pub fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    d[0] = (0..=b.len()).collect();
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let same = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + same);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

pub fn best_match<'n>(name: &str, options: impl Iterator<Item = &'n str>) -> Option<String> {
    let len = name.chars().count();
    let limit = match len {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    };
    let mut best: Option<(usize, &str)> = None;
    for o in options {
        if o.starts_with('_') && !name.starts_with('_') {
            continue;
        }
        let d = if o.eq_ignore_ascii_case(name) { 0 } else { distance(name, o) };
        if d <= limit && best.is_none_or(|(bd, bo)| d < bd || (d == bd && o < bo)) {
            best = Some((d, o));
        }
    }
    best.map(|b| b.1.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions() {
        let names = ["print", "length", "count"];
        assert_eq!(best_match("pritn", names.into_iter()).as_deref(), Some("print"));
        assert_eq!(best_match("prin", names.into_iter()).as_deref(), Some("print"));
        assert_eq!(best_match("lenght", names.into_iter()).as_deref(), Some("length"));
        assert_eq!(best_match("xy", names.into_iter()), None);
    }
}
