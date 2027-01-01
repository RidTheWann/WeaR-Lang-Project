//! Makes statements of the places where an `async` function pauses inside an expression.
//!
//! `generators` finds its way back only through statements, but `f(a(), await b)` pauses in the
//! middle of a call. Lowering writes such an `await` as a block inside the expression. Here it moves
//! in front of the statement, and whatever is evaluated before it goes into a variable first, so that
//! the order stays the same:
//!
//! ```text
//! f(a(), { run b; value })        t = a()
//!                                 run b
//!                                 f(t, value)
//! ```
//!
//! A `finally` block that pauses is taken apart, too: it runs behind the `try` that catches
//! everything, and then the function goes on in the way in which it left the `try`.

use crate::lower::{bi, ex, st};
use crate::walk::{walk_expr, walk_stmt, Visit};
use wear_ir::walk::{each_expr, each_stmt, Node};
use wear_ir::*;
use wear_syntax::source::Span;

const INT: TypeId = TypeTable::INT;
const BOOL: TypeId = TypeTable::BOOL;

pub fn hoist(p: &mut Program, f: FuncId) {
    let g = &mut p.funcs[f.0 as usize];
    let body = std::mem::take(&mut g.body);
    let locals = std::mem::take(&mut g.locals);
    let error = p.types.intern(Type::Class(p.error_class));
    let mut h = Hoist { p, locals, error };
    let body = h.block(body);
    let locals = h.locals;
    let g = &mut p.funcs[f.0 as usize];
    (g.body, g.locals) = (body, locals);
}

fn is_pause(s: &Stmt) -> bool {
    matches!(s.kind, StmtKind::Return(Some(_)))
}

fn pauses(e: &Expr) -> bool {
    let mut found = false;
    each_stmt(Node::Expr(e), &mut |s| found |= is_pause(s));
    found
}

fn pauses_in(b: &[Stmt]) -> bool {
    let mut found = false;
    each_stmt(Node::Block(b), &mut |s| found |= is_pause(s));
    found
}

/// Some of the expressions assigns the variable.
fn assigned(l: LocalId, later: &[&Expr]) -> bool {
    let root = |mut p: &Expr| loop {
        match &p.kind {
            ExprKind::Local(m) => return *m == l,
            ExprKind::Field(a, _) | ExprKind::TupleField(a, _) => p = a,
            _ => return false,
        }
    };
    let mut found = false;
    for e in later {
        each_stmt(Node::Expr(e), &mut |s| {
            found |= match &s.kind {
                StmtKind::Assign(p, _) | StmtKind::OpAssign(p, ..) | StmtKind::StrAppend(p, _) => root(p),
                _ => false,
            }
        });
        // A method of a struct may change its object.
        each_expr(Node::Expr(e), &mut |x| found |= matches!(&x.kind, ExprKind::Call(_, args) if args.first().is_some_and(root)));
    }
    found
}

/// Nobody notices whether it is evaluated.
fn is_idle(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Local(_) | ExprKind::None | ExprKind::Int(_) | ExprKind::Bool(_) => true,
        ExprKind::Field(a, _) | ExprKind::TupleField(a, _) | ExprKind::Unwrap { expr: a, checked: false } => is_idle(a),
        _ => false,
    }
}

fn int(n: i128, span: Span) -> Expr {
    ex(ExprKind::Int(n), INT, span)
}

fn not(e: Expr) -> Expr {
    let span = e.span;
    ex(ExprKind::Unary(UnOp::Not, Box::new(e)), BOOL, span)
}

/// Takes the operands out of an expression, in the order in which they are evaluated.
struct Take(Vec<Expr>);

impl Visit for Take {
    fn expr(&mut self, e: &mut Expr) {
        let empty = int(0, e.span);
        self.0.push(std::mem::replace(e, empty));
    }
}

struct Put(std::vec::IntoIter<Expr>);

impl Visit for Put {
    fn expr(&mut self, e: &mut Expr) {
        if let Some(x) = self.0.next() {
            *e = x;
        }
    }
}

/// The ways in which code can leave a `try`, as numbers for the variable that remembers them.
const RAISED: i128 = 1;
const RETURN: i128 = 2;
const BREAK: i128 = 3;
const CONTINUE: i128 = 4;

struct Hoist<'p> {
    p: &'p Program,
    locals: Vec<Local>,
    /// Type of a caught error.
    error: TypeId,
}

impl Hoist<'_> {
    fn new(&mut self, name: &str, ty: TypeId) -> LocalId {
        self.locals.push(Local { name: name.into(), ty, boxed: false, mutated: false, hidden: true });
        LocalId(self.locals.len() as u32 - 1)
    }

    fn block(&mut self, b: Block) -> Block {
        let mut out = Vec::with_capacity(b.len());
        for s in b {
            self.stmt(s, &mut out);
        }
        out
    }

    fn stmt(&mut self, s: Stmt, out: &mut Block) {
        if !pauses_in(std::slice::from_ref(&s)) {
            return out.push(s);
        }
        let span = s.span;
        // What comes in front of the statement stays with it in a block, so that it ends there.
        let mut ss = vec![];
        let kind = match s.kind {
            StmtKind::Return(Some(e)) => StmtKind::Return(Some(self.flat(e, &mut ss))),
            StmtKind::Let(l, Some(v)) => {
                out.push(st(StmtKind::Let(l, None), span));
                let v = self.flat(v, &mut ss);
                StmtKind::Assign(ex(ExprKind::Local(l), v.ty, span), v)
            }
            StmtKind::Assign(p, v) => {
                let p = self.place(p, &[&v], &mut ss);
                StmtKind::Assign(p, self.flat(v, &mut ss))
            }
            StmtKind::OpAssign(p, op, v) => {
                if self.stays(&p, &[&v]) {
                    let v = self.flat(v, &mut ss);
                    StmtKind::OpAssign(p, op, v)
                } else {
                    let (p, old, v) = self.old_value(p, v, &mut ss);
                    let ty = p.ty;
                    StmtKind::Assign(p, ex(ExprKind::Binary(op, Box::new(old), Box::new(v)), ty, span))
                }
            }
            StmtKind::StrAppend(p, v) => {
                if self.stays(&p, &[&v]) {
                    let v = self.flat(v, &mut ss);
                    StmtKind::StrAppend(p, v)
                } else {
                    let (p, old, v) = self.old_value(p, v, &mut ss);
                    StmtKind::Assign(p, bi(Builtin::StrConcat, vec![old, v], TypeTable::STR, span))
                }
            }
            StmtKind::Expr(e) => {
                let e = self.flat(e, &mut ss);
                if is_idle(&e) {
                    return out.push(st(StmtKind::Block(ss), span));
                }
                StmtKind::Expr(e)
            }
            StmtKind::Raise(e) => StmtKind::Raise(self.flat(e, &mut ss)),
            StmtKind::Print { parts, stderr } => StmtKind::Print { parts: self.operands(parts, &[], &mut ss), stderr },
            StmtKind::If(c, a, b) => {
                let c = self.flat(c, &mut ss);
                StmtKind::If(c, self.block(a), self.block(b))
            }
            StmtKind::Loop { cond, body, step } => {
                let mut body = self.block(body);
                let step = self.block(step);
                if pauses(&cond) {
                    let mut start = vec![];
                    let c = self.flat(cond, &mut start);
                    start.push(st(StmtKind::If(not(c), vec![st(StmtKind::Break, span)], vec![]), span));
                    start.append(&mut body);
                    let always = ex(ExprKind::Bool(true), BOOL, span);
                    StmtKind::Loop { cond: always, body: start, step }
                } else {
                    StmtKind::Loop { cond, body, step }
                }
            }
            StmtKind::ForRange { var, start, end, step, body } => {
                let mut bounds = self.operands(vec![start, end], &[], &mut ss).into_iter();
                let (start, end) = (bounds.next(), bounds.next());
                let (Some(start), Some(end)) = (start, end) else { unreachable!("two bounds") };
                StmtKind::ForRange { var, start, end, step, body: self.block(body) }
            }
            StmtKind::Try { body, catches, finally } => {
                let body = self.block(body);
                let catches: Vec<Catch> = catches.into_iter().map(|c| self.catch(c, span)).collect();
                match finally {
                    Some(f) if pauses_in(&f) => return self.finally(body, catches, f, span, out),
                    _ => StmtKind::Try { body, catches, finally },
                }
            }
            StmtKind::Block(b) => StmtKind::Block(self.block(b)),
            kind @ (StmtKind::Let(_, None) | StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue) => kind,
        };
        if ss.is_empty() {
            return out.push(st(kind, span));
        }
        ss.push(st(kind, span));
        out.push(st(StmtKind::Block(ss), span));
    }

    /// `except E as e: await f(); raise`: other errors may be raised in between, so the position of this one is kept.
    fn catch(&mut self, mut c: Catch, span: Span) -> Catch {
        if let (Some(var), true) = (c.var, pauses_in(&c.body)) {
            let e = ex(ExprKind::Local(var), self.locals[var.0 as usize].ty, span);
            let mut again = Again { var, site: self.new("site", INT), found: false, assigned: false };
            let mut body = c.body.clone();
            again.block(&mut body);
            if again.found && !again.assigned {
                let site = bi(Builtin::SiteAt, vec![e], INT, span);
                body.insert(0, st(StmtKind::Let(again.site, Some(site)), span));
                c.body = body;
            }
        }
        Catch { body: self.block(c.body), ..c }
    }

    /// `p op= v` where others can change `p` while `v` is awaited: the old value is read before.
    fn old_value(&mut self, p: Expr, v: Expr, out: &mut Block) -> (Expr, Expr, Expr) {
        let p = self.place(p, &[&v], out);
        let old = self.spill(p.clone(), out);
        let v = self.flat(v, out);
        (p, old, v)
    }

    fn spill(&mut self, e: Expr, out: &mut Block) -> Expr {
        let (ty, span) = (e.ty, e.span);
        let l = self.new("operand", ty);
        out.push(st(StmtKind::Let(l, Some(e)), span));
        ex(ExprKind::Local(l), ty, span)
    }

    /// The value is the same after `later`.
    fn stays(&self, e: &Expr, later: &[&Expr]) -> bool {
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::None | ExprKind::FuncRef(_) => true,
            ExprKind::Local(l) => !self.locals[l.0 as usize].boxed && !assigned(*l, later),
            ExprKind::Some(a) | ExprKind::Cast(a) | ExprKind::Upcast(a) | ExprKind::Downcast(a) | ExprKind::Unwrap { expr: a, checked: false } => {
                self.stays(a, later)
            }
            _ => false,
        }
    }

    /// Operands that are evaluated one after the other, and then `later`.
    fn operands(&mut self, xs: Vec<Expr>, later: &[&Expr], out: &mut Block) -> Vec<Expr> {
        let last = if later.iter().any(|e| pauses(e)) { xs.len() } else { xs.iter().rposition(pauses).unwrap_or(0) };
        let mut rest = xs.into_iter();
        let mut done = Vec::with_capacity(rest.len());
        while let Some(x) = rest.next() {
            let i = done.len();
            let x = self.flat(x, out);
            let after: Vec<&Expr> = rest.as_slice().iter().chain(later.iter().copied()).collect();
            done.push(if i >= last || self.stays(&x, &after) { x } else { self.spill(x, out) });
        }
        done
    }

    /// Takes the operands of a place apart that pause or that stand in front of a pause.
    fn place(&mut self, mut p: Expr, later: &[&Expr], out: &mut Block) -> Expr {
        let is_struct = |s: &Self, e: &Expr| matches!(s.p.types.get(e.ty), Type::Struct(_) | Type::Tuple(_));
        match &mut p.kind {
            ExprKind::Field(a, _) | ExprKind::TupleField(a, _) if is_struct(self, a) => {
                let inner = std::mem::replace(&mut **a, int(0, p.span));
                **a = self.place(inner, later, out);
            }
            ExprKind::Field(..) | ExprKind::Index { .. } | ExprKind::DictIndex(..) => {
                if let ExprKind::Index { unchecked, .. } = &mut p.kind {
                    // The list may get shorter during the pause.
                    *unchecked &= !later.iter().any(|e| pauses(e));
                }
                p = self.parts(p, later, out);
            }
            _ => {}
        }
        p
    }

    /// The same expression with operands that do not pause.
    fn parts(&mut self, mut e: Expr, later: &[&Expr], out: &mut Block) -> Expr {
        let mut take = Take(vec![]);
        walk_expr(&mut take, &mut e);
        let xs = self.operands(take.0, later, out);
        walk_expr(&mut Put(xs.into_iter()), &mut e);
        e
    }

    /// The value of `e` without a pause in it; everything up to the last one goes to `out`.
    fn flat(&mut self, mut e: Expr, out: &mut Block) -> Expr {
        if !pauses(&e) {
            return e;
        }
        let (ty, span) = (e.ty, e.span);
        match e.kind {
            ExprKind::Block(ss, v) => {
                for s in ss {
                    self.stmt(s, out);
                }
                self.flat(*v, out)
            }
            ExprKind::And(a, b) if pauses(&b) => self.short_circuit(*a, *b, true, out),
            ExprKind::Or(a, b) if pauses(&b) => self.short_circuit(*a, *b, false, out),
            ExprKind::Cond(c, a, b) if pauses(&a) || pauses(&b) => {
                let c = self.flat(*c, out);
                if ty == TypeTable::UNIT {
                    let branches = [*a, *b].map(|x| self.block(vec![st(StmtKind::Expr(x), span)]));
                    let [a, b] = branches;
                    out.push(st(StmtKind::If(c, a, b), span));
                    return ex(ExprKind::Block(vec![], Box::new(int(0, span))), ty, span);
                }
                let l = self.new("value", ty);
                out.push(st(StmtKind::Let(l, None), span));
                let place = ex(ExprKind::Local(l), ty, span);
                let branches = [*a, *b].map(|x| {
                    let mut ss = vec![];
                    let x = self.flat(x, &mut ss);
                    ss.push(st(StmtKind::Assign(place.clone(), x), span));
                    ss
                });
                let [a, b] = branches;
                out.push(st(StmtKind::If(c, a, b), span));
                place
            }
            ExprKind::Call(f, mut args) if self.p.funcs[f.0 as usize].self_inout => {
                let rest = args.split_off(1);
                let later: Vec<&Expr> = rest.iter().collect();
                let this = args.into_iter().next().map(|p| self.place(p, &later, out));
                let rest = self.operands(rest, &[], out);
                e.kind = ExprKind::Call(f, this.into_iter().chain(rest).collect());
                e
            }
            _ => self.parts(e, &[], out),
        }
    }

    fn short_circuit(&mut self, a: Expr, b: Expr, and: bool, out: &mut Block) -> Expr {
        let span = a.span;
        let l = self.new("value", BOOL);
        let value = ex(ExprKind::Local(l), BOOL, span);
        let a = self.flat(a, out);
        out.push(st(StmtKind::Let(l, Some(a)), span));
        let mut ss = vec![];
        let b = self.flat(b, &mut ss);
        ss.push(st(StmtKind::Assign(value.clone(), b), span));
        out.push(st(if and { StmtKind::If(value.clone(), ss, vec![]) } else { StmtKind::If(value.clone(), vec![], ss) }, span));
        value
    }

    // ------------------------------------------------------------- finally

    /// ```text
    /// why = 0
    /// while true:
    ///     try: body, which leaves with `why = ...; break`
    ///     except Error as e: err = e; why = 1
    ///     break
    /// finally block
    /// if why == 1: raise err
    /// if why == 2: return ...
    /// ```
    fn finally(&mut self, body: Block, catches: Vec<Catch>, finally: Block, span: Span, out: &mut Block) {
        let (why, err, e) = (self.new("why", INT), self.new("error", self.error), self.new("e", self.error));
        // The report names the line that raised the error, and not the end of the `finally`.
        let site = self.new("site", INT);
        let local = |l: LocalId, ty: TypeId| ex(ExprKind::Local(l), ty, span);
        let mut body = if catches.is_empty() { body } else { vec![st(StmtKind::Try { body, catches, finally: None }, span)] };
        let mut ways = Ways { why, used: [false; 5] };
        ways.block(&mut body, false);
        let note = vec![
            st(StmtKind::Assign(local(err, self.error), local(e, self.error)), span),
            st(StmtKind::Assign(local(why, INT), int(RAISED, span)), span),
            st(StmtKind::Assign(local(site, INT), bi(Builtin::SiteAt, vec![local(e, self.error)], INT, span)), span),
        ];
        let all = vec![Catch { class: self.p.error_class, var: Some(e), body: note }];
        let once = vec![st(StmtKind::Try { body, catches: all, finally: None }, span), st(StmtKind::Break, span)];
        let always = ex(ExprKind::Bool(true), BOOL, span);
        let mut ss = vec![
            st(StmtKind::Let(why, Some(int(0, span))), span),
            st(StmtKind::Let(site, Some(int(0, span))), span),
            st(StmtKind::Let(err, None), span),
            st(StmtKind::Loop { cond: always, body: once, step: vec![] }, span),
        ];
        ss.extend(self.block(finally));
        let ends = [
            (RAISED, StmtKind::Raise(local(err, self.error))),
            (RETURN, StmtKind::Return(None)),
            (BREAK, StmtKind::Break),
            (CONTINUE, StmtKind::Continue),
        ];
        for (n, kind) in ends {
            if n == RAISED || ways.used[n as usize] {
                let test = ex(ExprKind::Binary(BinOp::Eq, Box::new(local(why, INT)), Box::new(int(n, span))), BOOL, span);
                let mut then = vec![st(kind, span)];
                if n == RAISED {
                    let keep = bi(Builtin::SiteRaise, vec![local(err, self.error), local(site, INT)], TypeTable::UNIT, span);
                    then.insert(0, st(StmtKind::Expr(keep), span));
                }
                ss.push(st(StmtKind::If(test, then, vec![]), span));
            }
        }
        out.push(st(StmtKind::Block(ss), span));
    }
}

/// Raises the caught error `var` again at the position `site`.
struct Again {
    var: LocalId,
    site: LocalId,
    found: bool,
    assigned: bool,
}

impl Visit for Again {
    fn stmt(&mut self, s: &mut Stmt) {
        walk_stmt(self, s);
        let is_var = |e: &Expr| matches!(e.kind, ExprKind::Local(l) if l == self.var);
        match &s.kind {
            StmtKind::Assign(p, _) => self.assigned |= is_var(p),
            StmtKind::Raise(e) if is_var(e) => {
                let (e, span) = (e.clone(), s.span);
                let site = ex(ExprKind::Local(self.site), INT, span);
                let keep = st(StmtKind::Expr(bi(Builtin::SiteRaise, vec![e.clone(), site], TypeTable::UNIT, span)), span);
                s.kind = StmtKind::Block(vec![keep, st(StmtKind::Raise(e), span)]);
                self.found = true;
            }
            _ => {}
        }
    }
}

/// Turns the statements that leave a `try` into the end of the loop around its body.
struct Ways {
    why: LocalId,
    used: [bool; 5],
}

impl Ways {
    fn leave(&mut self, way: i128, span: Span) -> [Stmt; 2] {
        self.used[way as usize] = true;
        let why = ex(ExprKind::Local(self.why), INT, span);
        [st(StmtKind::Assign(why, int(way, span)), span), st(StmtKind::Break, span)]
    }

    /// `inner`: inside a loop of the body.
    fn block(&mut self, b: &mut Block, inner: bool) {
        let mut out = Vec::with_capacity(b.len());
        for mut s in std::mem::take(b) {
            let span = s.span;
            match &mut s.kind {
                StmtKind::Return(None) => out.extend(self.leave(RETURN, span)),
                StmtKind::Break if !inner => out.extend(self.leave(BREAK, span)),
                StmtKind::Continue if !inner => out.extend(self.leave(CONTINUE, span)),
                StmtKind::Loop { body, .. } | StmtKind::ForRange { body, .. } => {
                    let before = std::mem::take(&mut self.used[RETURN as usize]);
                    self.block(body, true);
                    let returns = self.used[RETURN as usize];
                    self.used[RETURN as usize] |= before;
                    out.push(s);
                    if returns {
                        let why = ex(ExprKind::Local(self.why), INT, span);
                        let left = ex(ExprKind::Binary(BinOp::Ne, Box::new(why), Box::new(int(0, span))), BOOL, span);
                        out.push(st(StmtKind::If(left, vec![st(StmtKind::Break, span)], vec![]), span));
                    }
                }
                _ => {
                    self.inside(&mut s, inner);
                    out.push(s);
                }
            }
        }
        *b = out;
    }

    fn inside(&mut self, s: &mut Stmt, inner: bool) {
        match &mut s.kind {
            StmtKind::If(_, a, b) => {
                self.block(a, inner);
                self.block(b, inner);
            }
            StmtKind::Block(b) => self.block(b, inner),
            StmtKind::Try { body, catches, .. } => {
                self.block(body, inner);
                catches.iter_mut().for_each(|c| self.block(&mut c.body, inner));
            }
            _ => {}
        }
    }
}
