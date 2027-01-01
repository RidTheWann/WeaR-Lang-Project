//! Syntactic questions about function bodies that must be answered before they are checked:
//! which names a block assigns, which it reads from outside, whether it returns a value.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

pub type Name = Rc<str>;

/// Calls `f` on every direct sub-expression of `e`. Bodies of block lambdas are not entered.
pub fn each_child<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Expr)) {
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
        ExprKind::Dict(kvs) => kvs.iter().for_each(|(k, v)| {
            k.iter().for_each(&mut *f);
            f(v);
        }),
        ExprKind::ListComp { elt, clauses } | ExprKind::SetComp { elt, clauses } | ExprKind::GenExp { elt, clauses } => {
            clause_children(clauses, f);
            f(elt);
        }
        ExprKind::DictComp { key, value, clauses } => {
            clause_children(clauses, f);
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
            params.iter().filter_map(|p| p.default.as_ref()).for_each(&mut *f);
            if let LambdaBody::Expr(b) = body {
                f(b)
            }
        }
    }
}

fn clause_children<'a>(clauses: &'a [CompClause], f: &mut dyn FnMut(&'a Expr)) {
    for c in clauses {
        match c {
            CompClause::For { iter, .. } => f(iter),
            CompClause::If(e) => f(e),
        }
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
    stmt_exprs(s).into_iter().any(|e| mentions(e, name))
        || child_blocks(s).into_iter().flatten().any(|s| mentions_name(s, name))
        || matches!(&s.kind, StmtKind::Func(f) if f.body.iter().any(|s| mentions_name(s, name)))
}

/// Direct child blocks of a statement (not those of nested functions).
pub fn child_blocks(s: &Stmt) -> Vec<&Block> {
    match &s.kind {
        StmtKind::If { branches, orelse } => branches.iter().map(|b| &b.1).chain(orelse.iter()).collect(),
        StmtKind::While { body, orelse, .. } | StmtKind::For { body, orelse, .. } => {
            std::iter::once(body).chain(orelse.iter()).collect()
        }
        StmtKind::Match { arms, .. } => arms.iter().map(|a| &a.body).collect(),
        StmtKind::Try { body, handlers, orelse, finally } => {
            let handlers = handlers.iter().map(|h| &h.body);
            std::iter::once(body).chain(handlers).chain(orelse.iter()).chain(finally.iter()).collect()
        }
        _ => vec![],
    }
}

/// Expressions that belong directly to a statement.
pub fn stmt_exprs(s: &Stmt) -> Vec<&Expr> {
    match &s.kind {
        StmtKind::Expr(e) | StmtKind::Del(e) | StmtKind::YieldFrom(e) => vec![e],
        StmtKind::Decl { target, value, .. } => {
            let mut v = vec![target];
            v.extend(value);
            v
        }
        StmtKind::Assign { targets, value } => targets.iter().chain(std::iter::once(value)).collect(),
        StmtKind::AugAssign { target, value, .. } => vec![target, value],
        StmtKind::If { branches, .. } => branches.iter().map(|b| &b.0).collect(),
        StmtKind::While { cond, .. } => vec![cond],
        StmtKind::For { iter, .. } => vec![iter],
        StmtKind::Match { subject, arms } => {
            let mut v = vec![subject];
            for a in arms {
                a.patterns.iter().for_each(|p| pattern_values(p, &mut v));
                v.extend(&a.guard);
            }
            v
        }
        StmtKind::Return(e) | StmtKind::Yield(e) => e.iter().collect(),
        StmtKind::Raise(e, cause) => e.iter().chain(cause.iter()).collect(),
        StmtKind::Assert { cond, msg } => std::iter::once(cond).chain(msg.iter()).collect(),
        _ => vec![],
    }
}

/// `return <value>` occurs in the body (nested functions excluded).
pub fn returns_value(b: &Block) -> bool {
    b.iter().any(|s| {
        matches!(s.kind, StmtKind::Return(Some(_))) || child_blocks(s).into_iter().any(returns_value)
    })
}

/// `yield` occurs in the body (nested functions excluded): the function is a generator.
pub fn yields(b: &Block) -> bool {
    first_yield(b).is_some()
}

pub fn first_yield(b: &Block) -> Option<Span> {
    b.iter().find_map(|s| match s.kind {
        StmtKind::Yield(_) | StmtKind::YieldFrom(_) => Some(s.span),
        _ => child_blocks(s).into_iter().find_map(first_yield),
    })
}

/// The body has a `try` or a `with`: there may be something to do when a generator is left half way.
pub fn cleans_up(b: &Block) -> bool {
    b.iter().any(|s| matches!(s.kind, StmtKind::Try { .. }) || child_blocks(s).into_iter().any(cleans_up))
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
    b.iter().any(|s| stmt_exprs(s).into_iter().any(expr) || child_blocks(s).into_iter().any(stops))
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
            child_blocks(s).into_iter().for_each(|b| count(b, is_none, n));
        }
    }
    let mut n = (0, 0);
    count(b, is_none, &mut n);
    n.0 > 0 && n.1 > 0
}

/// Names bound by an assignment target.
pub fn target_names(t: &Expr, out: &mut Vec<(Name, Span)>) {
    match &t.kind {
        ExprKind::Name(n) => out.push((n.clone(), t.span)),
        ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| target_names(t, out)),
        ExprKind::Star(t) => target_names(t, out),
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

/// Names that plain assignments create at function level, with the place of the first one.
/// `outer` holds block-scoped names already visible (parameters).
pub fn plain_locals(body: &Block, outer: &[Name], top_level: bool) -> HashMap<Name, Span> {
    let mut w = Locals { scopes: vec![outer.iter().cloned().collect()], found: HashMap::new(), globals: HashSet::new() };
    w.block(body, top_level);
    for g in &w.globals {
        w.found.remove(g);
    }
    w.found
}

struct Locals {
    scopes: Vec<HashSet<Name>>,
    found: HashMap<Name, Span>,
    globals: HashSet<Name>,
}

impl Locals {
    fn plain(&mut self, target: &Expr) {
        let mut names = vec![];
        target_names(target, &mut names);
        self.names(names);
    }

    fn names(&mut self, names: Vec<(Name, Span)>) {
        for (n, span) in names {
            if !self.scopes.iter().any(|s| s.contains(&n)) {
                self.found.entry(n).or_insert(span);
            }
        }
    }

    fn block(&mut self, b: &Block, top: bool) {
        self.scopes.push(HashSet::new());
        for s in b {
            let mut names = vec![];
            stmt_exprs(s).into_iter().for_each(|e| walrus_names(e, &mut names));
            self.names(names);
            match &s.kind {
                StmtKind::Decl { kind: DeclKind::Bare, target, .. } => self.plain(target),
                StmtKind::Decl { target, .. } => {
                    if top {
                        self.plain(target);
                    } else {
                        let mut names = vec![];
                        target_names(target, &mut names);
                        self.scopes.last_mut().expect("scope").extend(names.into_iter().map(|n| n.0));
                    }
                }
                StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| self.plain(t)),
                StmtKind::Global(names) => self.globals.extend(names.iter().map(|n| n.name.clone())),
                StmtKind::For { target, body, orelse, .. } => {
                    let mut names = vec![];
                    target_names(target, &mut names);
                    self.scopes.push(names.into_iter().map(|n| n.0).collect());
                    self.block(body, false);
                    self.scopes.pop();
                    orelse.iter().for_each(|b| self.block(b, false));
                }
                StmtKind::Match { arms, .. } => {
                    for a in arms {
                        let mut names = vec![];
                        a.patterns.iter().for_each(|p| pattern_names(p, &mut names));
                        self.scopes.push(names.into_iter().collect());
                        self.block(&a.body, false);
                        self.scopes.pop();
                    }
                }
                StmtKind::Try { body, handlers, orelse, finally } => {
                    self.block(body, false);
                    orelse.iter().for_each(|b| self.block(b, false));
                    for h in handlers {
                        self.scopes.push(h.name.iter().map(|n| n.name.clone()).collect());
                        self.block(&h.body, false);
                        self.scopes.pop();
                    }
                    if let Some(f) = finally {
                        self.block(f, false)
                    }
                }
                _ => child_blocks(s).into_iter().for_each(|b| self.block(b, false)),
            }
        }
        self.scopes.pop();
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
}

pub fn writes(b: &Block) -> Writes {
    let mut w = Writes::default();
    writes_block(b, &mut w, false);
    w
}

fn note_write(t: &Expr, w: &mut Writes, nested: bool) {
    let mut names = vec![];
    target_names(t, &mut names);
    for (n, _) in names {
        *w.names.entry(n.clone()).or_insert(0) += 1;
        if nested {
            w.in_closures.insert(n);
        }
    }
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
            StmtKind::Func(f) => writes_block(&f.body, w, true),
            StmtKind::Del(Expr { kind: ExprKind::Name(n), .. }) if !nested => drop(w.dels.insert(n.clone())),
            _ => {}
        }
        stmt_exprs(s).into_iter().for_each(|e| writes_in(e, w, nested));
        child_blocks(s).into_iter().for_each(|b| writes_block(b, w, nested));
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
            each_child(e, &mut |c| writes_in(c, w, nested));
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
    each_child(e, &mut |c| writes_in(c, w, nested));
}

/// Names of the fields that this code may change. What `__init__` gives to its own `self` is not
/// among them: that is the first value.
pub fn changed_fields(b: &Block, init: bool, out: &mut HashSet<Name>) {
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
        each_child(e, &mut |c| expr(c, init, out));
    }
    for s in b {
        match &s.kind {
            StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| target(t, init, out)),
            StmtKind::Decl { target: t, .. } | StmtKind::AugAssign { target: t, .. } | StmtKind::For { target: t, .. } => {
                target(t, init, out)
            }
            StmtKind::Func(f) => changed_fields(&f.body, false, out),
            _ => {}
        }
        stmt_exprs(s).into_iter().for_each(|e| expr(e, init, out));
        child_blocks(s).into_iter().for_each(|b| changed_fields(b, init, out));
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
        inner && stmt_exprs(s).into_iter().all(|e| expr(e, name)) && child_blocks(s).into_iter().all(|b| only_handed_on(b, name))
    })
}

pub fn used_names(b: &Block, out: &mut HashSet<Name>) {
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
        stmt_exprs(s).into_iter().for_each(|e| expr(e, out));
        child_blocks(s).into_iter().for_each(|b| used_names(b, out));
    }
}

/// Names assigned inside the lambdas of top-level code; those assign the module's variables.
pub fn lambda_writes(b: &Block) -> HashSet<Name> {
    fn blocks(b: &Block, w: &mut Writes) {
        for s in b {
            stmt_exprs(s).into_iter().for_each(|e| lambdas(e, w));
            child_blocks(s).into_iter().for_each(|b| blocks(b, w));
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
    let mut w = Free::default();
    w.function(params, body);
    w.free
}

/// The same for an expression.
pub fn free_in_expr(e: &Expr) -> HashSet<Name> {
    let mut w = Free::default();
    w.expr(e);
    w.free
}

/// The same for a lambda.
pub fn free_in_lambda(params: &[Param], body: &LambdaBody) -> HashSet<Name> {
    let mut w = Free::default();
    w.lambda(params, body);
    w.free
}

/// The same for a comprehension.
pub fn free_in_comp(elt: &Expr, clauses: &[CompClause]) -> HashSet<Name> {
    let mut w = Free::default();
    w.clauses(clauses, &[elt]);
    w.free
}

/// Names in a function body that nothing inside it defines, with the place of the first use.
pub fn unbound_names(params: &[Param], body: &Block) -> Vec<(Name, Span)> {
    let mut w = Free { own_plain: true, ..Free::default() };
    w.function(params, body);
    let mut v: Vec<(Name, Span)> = w.at.into_iter().collect();
    v.sort_by_key(|n| n.1);
    v
}

/// The same for a lambda with an expression.
pub fn unbound_in_expr(params: &[Param], e: &Expr) -> Vec<(Name, Span)> {
    let mut w = Free { own_plain: true, ..Free::default() };
    w.scopes.push(params.iter().map(|p| p.name.name.clone()).collect());
    w.expr(e);
    let mut v: Vec<(Name, Span)> = w.at.into_iter().collect();
    v.sort_by_key(|n| n.1);
    v
}

#[derive(Default)]
struct Free {
    scopes: Vec<HashSet<Name>>,
    free: HashSet<Name>,
    at: HashMap<Name, Span>,
    /// Plain assignments create variables of the function they are in.
    own_plain: bool,
}

impl Free {
    fn use_name(&mut self, n: &Name) {
        if !self.scopes.iter().any(|s| s.contains(n)) {
            self.free.insert(n.clone());
        }
    }

    fn function(&mut self, params: &[Param], body: &Block) {
        params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| self.expr(d));
        let mut ps: Vec<Name> = params.iter().map(|p| p.name.name.clone()).collect();
        if self.own_plain {
            let mut out = vec![];
            declared_globals(body, &mut out);
            ps.extend(plain_locals(body, &ps, false).into_keys().chain(out.into_iter().map(|i| i.name)));
        }
        // A plain assignment to a name of the enclosing function changes that variable, so assigned
        // names count as free too; the caller decides whether they exist outside.
        for n in plain_locals(body, &ps, false).into_keys() {
            self.use_name(&n);
        }
        self.scopes.push(ps.into_iter().collect());
        self.block(body);
        self.scopes.pop();
    }

    fn block(&mut self, b: &Block) {
        let mut scope: HashSet<Name> = HashSet::new();
        for s in b {
            if let StmtKind::Func(f) = &s.kind {
                scope.insert(f.name.name.clone());
            }
        }
        self.scopes.push(scope);
        for s in b {
            match &s.kind {
                StmtKind::Func(f) => self.function(&f.params, &f.body),
                StmtKind::Decl { kind, target, value, .. } => {
                    value.iter().for_each(|v| self.expr(v));
                    if *kind == DeclKind::Bare {
                        self.expr(target);
                    } else {
                        self.declare(target);
                    }
                }
                StmtKind::For { target, iter, body, orelse } => {
                    self.expr(iter);
                    self.scopes.push(HashSet::new());
                    self.declare(target);
                    self.block(body);
                    self.scopes.pop();
                    orelse.iter().for_each(|b| self.block(b));
                }
                StmtKind::Match { subject, arms } => {
                    self.expr(subject);
                    for a in arms {
                        let mut names = vec![];
                        a.patterns.iter().for_each(|p| pattern_names(p, &mut names));
                        self.scopes.push(names.into_iter().collect());
                        let mut values = vec![];
                        a.patterns.iter().for_each(|p| pattern_values(p, &mut values));
                        values.into_iter().chain(&a.guard).for_each(|g| self.expr(g));
                        self.block(&a.body);
                        self.scopes.pop();
                    }
                }
                StmtKind::Try { body, handlers, orelse, finally } => {
                    self.block(body);
                    orelse.iter().for_each(|b| self.block(b));
                    for h in handlers {
                        self.scopes.push(h.name.iter().map(|n| n.name.clone()).collect());
                        self.block(&h.body);
                        self.scopes.pop();
                    }
                    finally.iter().for_each(|f| self.block(f));
                }
                _ => {
                    stmt_exprs(s).into_iter().for_each(|e| self.expr(e));
                    child_blocks(s).into_iter().for_each(|b| self.block(b));
                }
            }
        }
        self.scopes.pop();
    }

    fn lambda(&mut self, params: &[Param], body: &LambdaBody) {
        match body {
            LambdaBody::Block(b) => self.function(params, b),
            LambdaBody::Expr(b) => {
                params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| self.expr(d));
                self.scopes.push(params.iter().map(|p| p.name.name.clone()).collect());
                self.expr(b);
                self.scopes.pop();
            }
        }
    }

    fn clauses(&mut self, clauses: &[CompClause], parts: &[&Expr]) {
        self.scopes.push(HashSet::new());
        for c in clauses {
            match c {
                CompClause::For { target, iter } => {
                    self.expr(iter);
                    self.declare(target);
                }
                CompClause::If(c) => self.expr(c),
            }
        }
        parts.iter().for_each(|p| self.expr(p));
        self.scopes.pop();
    }

    fn declare(&mut self, target: &Expr) {
        let mut names = vec![];
        target_names(target, &mut names);
        self.scopes.last_mut().expect("scope").extend(names.into_iter().map(|n| n.0));
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(n) => {
                if !self.scopes.iter().any(|s| s.contains(n)) {
                    self.at.entry(n.clone()).or_insert(e.span);
                }
                self.use_name(n)
            }
            ExprKind::Lambda { params, body } => self.lambda(params, body),
            ExprKind::Walrus { name, value } => {
                self.expr(value);
                self.use_name(&name.name);
            }
            ExprKind::ListComp { clauses, .. }
            | ExprKind::SetComp { clauses, .. }
            | ExprKind::GenExp { clauses, .. }
            | ExprKind::DictComp { clauses, .. } => {
                match &e.kind {
                    ExprKind::DictComp { key, value, .. } => self.clauses(clauses, &[key, value]),
                    ExprKind::ListComp { elt, .. } | ExprKind::SetComp { elt, .. } | ExprKind::GenExp { elt, .. } => {
                        self.clauses(clauses, &[elt])
                    }
                    _ => {}
                }
            }
            _ => {
                let mut kids = vec![];
                each_child(e, &mut |c| kids.push(c));
                kids.into_iter().for_each(|c| self.expr(c));
            }
        }
    }
}

/// All `global` declarations in nested functions of a block, and in the methods of its classes.
pub fn declared_globals(b: &Block, out: &mut Vec<Ident>) {
    for s in b {
        match &s.kind {
            StmtKind::Global(names) => out.extend(names.iter().cloned()),
            StmtKind::Func(f) => declared_globals(&f.body, out),
            StmtKind::Class(c) => c.methods.iter().for_each(|m| declared_globals(&m.body, out)),
            StmtKind::Enum(c) => c.methods.iter().for_each(|m| declared_globals(&m.body, out)),
            StmtKind::Extend(c) => c.methods.iter().for_each(|m| declared_globals(&m.body, out)),
            _ => {}
        }
        stmt_exprs(s).into_iter().for_each(|e| globals_in_expr(e, out));
        child_blocks(s).into_iter().for_each(|b| declared_globals(b, out));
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
        stmt_exprs(s).into_iter().for_each(|e| expr(e, out));
        child_blocks(s).into_iter().for_each(|b| self_calls(b, out));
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
