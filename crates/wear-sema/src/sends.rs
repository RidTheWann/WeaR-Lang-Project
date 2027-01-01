//! Generators that get values: `x = yield v` with `g.send(x)`, `g.throw(e)`, `return x` behind a
//! `yield`, and `r = yield from g()`.
//!
//! For the checker a `yield` only sends a value out. A function that also waits for one becomes two:
//! its steps, an ordinary generator that finds in a mailbox what the caller sent, and a function
//! under the old name that puts mailbox and generator into one object:
//!
//! ```text
//! def average():               def average~(mail):            def average():
//!     total = 0.0                  total = 0.0                     mail = __Mail()
//!     while True:                  while True:                     return __Sending(average~(mail), mail)
//!         x = yield total              yield total
//!         total += x                   x = mail.need()
//!                                      total += x
//! ```
//!
//! The parser writes a `yield` inside an expression as the call of a function with the name `YIELD`
//! or `YIELD_FROM`, which no program can define.

use crate::decorate::{attr, blocks_mut, call, exprs_mut, ident, name, param, parts_mut, stmt};
use crate::scan::{self, each_child, Name};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

pub use wear_syntax::ast::{YIELD, YIELD_FROM};

const MAIL: &str = "__mail";

/// A function of the library for the code that is written here.
fn help(f: &str, args: Vec<Expr>, span: Span) -> Expr {
    call(attr("__Sends", &ident(f, span), span), args, span)
}

pub fn module(body: &mut Block, diags: &mut Vec<Diag>) {
    // `g.throw(e)` works only with a mailbox.
    let mut throws = false;
    crate::decorate::rewrite_all(body, &mut |e| {
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        if !matches!(&callee.kind, ExprKind::Attr { name, .. } if &*name.name == "throw") || args.is_empty() || args.len() > 3 {
            return;
        }
        throws = true;
        // The old form with a class and its value.
        if args.len() > 1 {
            let value = args.swap_remove(1);
            args.clear();
            args.push(value);
        }
        // `g.throw(ValueError)`
        if let ExprKind::Name(n) = &args[0].value.kind {
            if n.chars().next().is_some_and(char::is_uppercase) && n.chars().any(char::is_lowercase) {
                let class = args[0].value.clone();
                let span = class.span;
                args[0].value = call(class, vec![], span);
            }
        }
    });
    let mut s = Sends { diags, throws, count: 0 };
    s.block(body);
}

struct Sends<'d> {
    diags: &'d mut Vec<Diag>,
    throws: bool,
    count: u32,
}

/// What the function around a `yield` is like.
struct Around<'b> {
    /// Its body as it was written.
    body: &'b Block,
    /// `return x` occurs, and there is a way without a value.
    result: Outcome,
}

#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    Nothing,
    Always,
    Maybe,
}

fn is_yield(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Name(n) if &**n == YIELD || &**n == YIELD_FROM))
}

fn asks(e: &Expr) -> bool {
    let mut found = is_yield(e);
    each_child(e, &mut |x| found |= asks(x));
    found
}

fn first(e: &Expr) -> Option<Span> {
    if is_yield(e) {
        return Some(e.span);
    }
    let mut at = None;
    each_child(e, &mut |x| at = at.or(first(x)));
    at
}

fn block_asks(b: &Block) -> bool {
    b.iter().any(|s| scan::stmt_exprs(s).into_iter().any(asks) || scan::child_blocks(s).into_iter().any(block_asks))
}

/// Statements behind this one are reached.
fn goes_on(b: &Block) -> bool {
    fn leaves(b: &Block) -> bool {
        b.iter().any(|s| match &s.kind {
            StmtKind::Break => true,
            StmtKind::While { .. } | StmtKind::For { .. } => false,
            _ => scan::child_blocks(s).into_iter().any(leaves),
        })
    }
    !b.iter().any(|s| match &s.kind {
        StmtKind::Return(_) | StmtKind::Raise(..) => true,
        StmtKind::While { cond, body, .. } => matches!(cond.kind, ExprKind::Bool(true) | ExprKind::Int(1)) && !leaves(body),
        StmtKind::If { branches, orelse: Some(o) } => !branches.iter().any(|b| goes_on(&b.1)) && !goes_on(o),
        StmtKind::Try { body, handlers, orelse, finally } => {
            let through = goes_on(body) && orelse.as_ref().is_none_or(goes_on);
            !through && handlers.iter().all(|h| !goes_on(&h.body)) || finally.as_ref().is_some_and(|f| !goes_on(f))
        }
        _ => false,
    })
}

fn returns(b: &Block, value: bool) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Return(e) => e.as_ref().is_some_and(|e| !matches!(e.kind, ExprKind::None)) == value,
        _ => scan::child_blocks(s).into_iter().any(|b| returns(b, value)),
    })
}

/// What becomes of the value of a `yield` inside an expression.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// `total += yield`: none would be a mistake.
    Needs,
    /// `print((yield))`: any value will do.
    Looks,
    /// `(yield x) or 1`, `(v := (yield x)) is not None`: none has a meaning of its own.
    Tests,
}

/// The place of the operand with this number in `e`, which itself stands at `outer`.
fn place_in(e: &Expr, child: usize, outer: Place) -> Place {
    let none = |e: &Expr| matches!(e.kind, ExprKind::None);
    match &e.kind {
        ExprKind::Not(_) => Place::Tests,
        ExprKind::And(..) | ExprKind::Or(..) | ExprKind::Coalesce(..) | ExprKind::Cond { .. } => {
            if child == 0 { Place::Tests } else { outer }
        }
        ExprKind::Compare(a, rest) if none(a) || rest.iter().any(|r| none(&r.1)) => Place::Tests,
        ExprKind::Compare(_, rest) if rest.iter().all(|r| matches!(r.0, CmpOp::Eq | CmpOp::Ne | CmpOp::Is | CmpOp::IsNot)) => Place::Looks,
        ExprKind::Walrus { .. } => outer,
        ExprKind::FString(_) => Place::Looks,
        ExprKind::Call { callee, .. } if child > 0 && shows(callee) => Place::Looks,
        _ => Place::Needs,
    }
}

/// A function that takes none as well as any other value.
fn shows(callee: &Expr) -> bool {
    matches!(&callee.kind, ExprKind::Name(n) if matches!(&**n, "print" | "cetak" | "repr" | "str" | "isinstance" | "bool"))
}

/// How the function uses the variable that a `yield` gives a value: none may be meant, or it would be a mistake.
fn may_be_none(b: &Block, n: &Name) -> bool {
    let is = |e: &Expr| matches!(&e.kind, ExprKind::Name(m) if m == n);
    /// Whether the value is needed (true) or only looked at.
    fn expr(e: &Expr, is: &dyn Fn(&Expr) -> bool, out: &mut (bool, bool)) {
        let test = |e: &Expr, out: &mut (bool, bool)| out.0 |= is(e);
        let need = |e: &Expr, out: &mut (bool, bool)| out.1 |= is(e);
        match &e.kind {
            ExprKind::Compare(a, rest) => {
                let none = |e: &Expr| matches!(e.kind, ExprKind::None);
                if rest.iter().any(|r| none(&r.1)) || none(a) {
                    test(a, out);
                    rest.iter().for_each(|r| test(&r.1, out));
                } else if rest.iter().any(|r| !matches!(r.0, CmpOp::Eq | CmpOp::Ne)) {
                    need(a, out);
                    rest.iter().for_each(|r| need(&r.1, out));
                }
            }
            ExprKind::Not(a) => test(a, out),
            ExprKind::And(a, b) | ExprKind::Or(a, b) => {
                test(a, out);
                test(b, out);
            }
            ExprKind::Coalesce(a, _) | ExprKind::Cond { cond: a, .. } => test(a, out),
            ExprKind::Binary(_, a, b) => {
                need(a, out);
                need(b, out);
            }
            ExprKind::Unary(_, a) | ExprKind::Attr { obj: a, .. } | ExprKind::Slice { obj: a, .. } => need(a, out),
            ExprKind::Index { obj, index } => {
                need(obj, out);
                need(index, out);
            }
            ExprKind::Call { callee, args } => {
                need(callee, out);
                if !is_yield(e) && !shows(callee) {
                    args.iter().for_each(|a| need(&a.value, out));
                }
            }
            _ => {}
        }
        each_child(e, &mut |x| expr(x, is, out));
    }
    fn block(b: &Block, is: &dyn Fn(&Expr) -> bool, out: &mut (bool, bool)) {
        for s in b {
            match &s.kind {
                StmtKind::If { branches, .. } => out.0 |= branches.iter().any(|b| is(&b.0)),
                StmtKind::While { cond, .. } => out.0 |= is(cond),
                StmtKind::AugAssign { target, value, .. } => out.1 |= is(target) || is(value),
                StmtKind::For { iter, .. } => out.1 |= is(iter),
                StmtKind::Match { subject, .. } => out.0 |= is(subject),
                _ => {}
            }
            scan::stmt_exprs(s).into_iter().for_each(|e| expr(e, is, out));
            scan::child_blocks(s).into_iter().for_each(|b| block(b, is, out));
        }
    }
    let mut out = (false, false);
    block(b, &is, &mut out);
    out.0 || !out.1
}

impl Sends<'_> {
    /// The functions of a block, wherever they are.
    fn block(&mut self, b: &mut Block) {
        for s in std::mem::take(b) {
            let mut s = s;
            let span = s.span;
            match &mut s.kind {
                StmtKind::Func(f) => {
                    if let Some(steps) = self.func(f, None) {
                        b.push(stmt(StmtKind::Func(steps), span));
                    }
                }
                StmtKind::Class(c) => {
                    let c = Rc::make_mut(c);
                    let class = c.name.name.clone();
                    self.methods(&mut c.methods, &class);
                }
                StmtKind::Enum(c) => {
                    let c = Rc::make_mut(c);
                    let class = c.name.name.clone();
                    self.methods(&mut c.methods, &class);
                }
                _ => blocks_mut(&mut s, &mut |b| self.block(b)),
            }
            b.push(s);
        }
    }

    fn methods(&mut self, methods: &mut Vec<Rc<FuncDef>>, class: &str) {
        let steps: Vec<_> = methods.iter_mut().filter_map(|m| self.func(m, Some(class))).collect();
        methods.extend(steps);
    }

    /// The steps of the function, which then only creates the object.
    fn func(&mut self, f: &mut Rc<FuncDef>, class: Option<&str>) -> Option<Rc<FuncDef>> {
        if !has_functions(&f.body) && !block_asks(&f.body) && !scan::yields(&f.body) {
            return None;
        }
        self.block(&mut Rc::make_mut(f).body);
        let waits = block_asks(&f.body);
        if f.is_async {
            if waits {
                self.only_out(&f.body, "an asynchronous generator only sends values out", "generator asinkron hanya mengirim nilai keluar");
            }
            return None;
        }
        let value = returns(&f.body, true);
        let throws = self.throws && !f.decorators.iter().any(|d| d.path().ends_with("contextmanager"));
        if !waits && !(scan::yields(&f.body) && (value || throws)) {
            return None;
        }
        let ends = goes_on(&f.body);
        let on = ends || returns(&f.body, false);
        let result = match (value, on) {
            (false, _) => Outcome::Nothing,
            (true, false) => Outcome::Always,
            (true, true) => Outcome::Maybe,
        };
        let span = f.name.span;
        if f.params.iter().any(|p| p.star) {
            // The steps get what the function got: the list, and not the tuple that the body makes of it.
            crate::star_args::function(f);
        }
        let old = f.body.clone();
        let around = Around { body: &old, result };
        let mut body = vec![];
        self.steps(old.clone(), &around, &mut body);
        if ends {
            body.push(self.finish(None, &around, span));
        }
        if !scan::yields(&body) {
            // The one `yield` stands where it does not work, which has been reported.
            return None;
        }
        let f = Rc::make_mut(f);
        // No program can have such a name, and a subclass with a method of the same name does not replace it.
        let steps_name: Name = match class {
            Some(c) => format!("{}~{c}", f.name.name).into(),
            None => format!("{}~", f.name.name).into(),
        };
        let types = f.ret.take();
        let (mut mail, mut elem) = (vec![], None);
        if let Some(TypeExpr { kind: TypeExprKind::Name { args, .. }, span }) = types {
            // `Generator[Yield, Send, Return]`, `Iterator[Yield]`
            elem = args.first().cloned();
            if let [_, s, r] = &args[..] {
                let none = |t: &TypeExpr| matches!(&t.kind, TypeExprKind::Name { path, .. } if path.len() == 1 && &*path[0].name == "none");
                let known = |t: &TypeExpr| !none(t) && !crate::decorate::is_any(t);
                if known(s) && (known(r) || !value) {
                    let nothing = || TypeExpr { span, kind: TypeExprKind::Optional(Box::new(crate::decorate::named_type("__Nothing", span))) };
                    let r = if known(r) { r.clone() } else { nothing() };
                    mail = vec![s.clone(), r];
                }
            }
        }
        let is_static = f.decorators.iter().any(|d| matches!(&*d.path(), "staticmethod" | "static"));
        let kept = |d: &&Decorator| class.is_some() && matches!(&*d.path(), "staticmethod" | "static" | "classmethod");
        let mut params: Vec<Param> = f.params.clone();
        let at = usize::from(class.is_some() && !is_static && f.cls.is_none() && !params.is_empty());
        let args = params[at..].iter().map(|p| name(&p.name.name, span));
        let args: Vec<Expr> = std::iter::once(name(MAIL, span)).chain(args).collect();
        for p in &mut params {
            if (p.star || p.rest) && matches!(&p.ty, Some(TypeExpr { kind: TypeExprKind::Name { args, .. }, .. }) if args.is_empty()) {
                // `*args` without a type: whatever the function got.
                p.ty = None;
            }
            (p.default, p.star, p.named, p.rest) = (None, false, false, false);
        }
        params.insert(at, param(MAIL, None, span));
        let steps = FuncDef {
            name: ident(steps_name.clone(), span),
            params,
            ret: elem.map(|e| TypeExpr { span, kind: TypeExprKind::Name { path: vec![ident("iter", span)], args: vec![e] } }),
            body,
            export: false,
            decorators: f.decorators.iter().filter(kept).cloned().collect(),
            doc: None,
            ..f.clone()
        };
        let field = ident(steps_name.clone(), span);
        let callee = match (class, &f.cls) {
            (None, _) => name(&steps_name, span),
            (Some(_), Some(cls)) => attr(&cls.name, &field, span),
            (Some(c), None) if is_static => attr(c, &field, span),
            _ => attr("self", &field, span),
        };
        // The types of the three calls below have nothing to do with each other, so the calls need places of their own.
        let (at_start, at_end) = (Span { hi: span.lo, ..span }, Span { lo: span.hi, ..span });
        let made = call(name("__Mail", span), vec![], at_start);
        let ty = (!mail.is_empty()).then(|| TypeExpr { span, kind: TypeExprKind::Name { path: vec![ident("__Mail", span)], args: mail } });
        let decl = StmtKind::Decl { kind: DeclKind::Var, target: name(MAIL, span), ty, value: Some(made) };
        f.body = vec![stmt(decl, span)];
        if handles_exit(&old) {
            let yes = Expr { kind: ExprKind::Bool(true), span };
            f.body.push(stmt(StmtKind::Assign { targets: vec![attr(MAIL, &ident("exits", span), span)], value: yes }, span));
        }
        if !on && !value {
            // Nobody will ever see a result.
            let nothing = help("nothing", vec![], span);
            f.body.push(stmt(StmtKind::Expr(call(attr(MAIL, &ident("endless", span), span), vec![nothing], span)), span));
        }
        let object = call(name("__Sending", span), vec![call(callee, args, at_end), name(MAIL, span)], span);
        f.body.push(stmt(StmtKind::Return(Some(object)), span));
        Some(Rc::new(steps))
    }

    /// Reports every `yield` inside an expression of the block.
    fn only_out(&mut self, b: &Block, en: &str, id: &str) {
        for s in b {
            for e in scan::stmt_exprs(s) {
                if let Some(span) = first(e) {
                    self.diags.push(
                        Diag::error(span, "`yield` is a statement here, it has no value", "`yield` (`hasilkan`) di sini adalah pernyataan, tidak punya nilai").help(
                            format!("{en}; write `yield x` on a line of its own"),
                            format!("{id}; tulis `hasilkan x` pada barisnya sendiri"),
                        ),
                    );
                }
            }
            scan::child_blocks(s).into_iter().for_each(|b| self.only_out(b, en, id));
        }
    }

    // ------------------------------------------------------------- the body

    fn fresh(&mut self) -> Name {
        self.count += 1;
        format!("__sent_{}", self.count).into()
    }

    /// `mail.finish(value)`
    fn finish(&mut self, value: Option<Expr>, around: &Around, span: Span) -> Stmt {
        let none = Expr { kind: ExprKind::None, span };
        let value = match around.result {
            Outcome::Nothing => help("nothing", vec![], span),
            Outcome::Always => value.unwrap_or(none),
            Outcome::Maybe => help("maybe", vec![value.unwrap_or(none)], span),
        };
        stmt(StmtKind::Expr(call(attr(MAIL, &ident("finish", span), span), vec![value], span)), span)
    }

    fn steps(&mut self, b: Block, around: &Around, out: &mut Block) {
        for s in b {
            self.step(s, around, out);
        }
    }

    fn inner(&mut self, b: Block, around: &Around) -> Block {
        let mut out = vec![];
        self.steps(b, around, &mut out);
        out
    }

    /// One statement of the function, with everything it waits for in front of it.
    fn step(&mut self, mut s: Stmt, around: &Around, out: &mut Block) {
        let span = s.span;
        match s.kind {
            StmtKind::Expr(mut e) if is_yield(&e) => {
                self.parts(&mut e, Place::Needs, around, out);
                self.send_out(e, None, around, out);
            }
            StmtKind::Yield(x) => {
                let mut args = vec![];
                args.extend(x);
                let mut e = call(name(YIELD, span), args, span);
                self.parts(&mut e, Place::Needs, around, out);
                self.send_out(e, None, around, out);
            }
            StmtKind::YieldFrom(x) => {
                let mut e = call(name(YIELD_FROM, span), vec![x], span);
                self.parts(&mut e, Place::Needs, around, out);
                self.send_out(e, None, around, out);
            }
            StmtKind::Return(e) => {
                let mut e = e.filter(|e| !matches!(e.kind, ExprKind::None));
                if let Some(e) = &mut e {
                    self.settle(e, Place::Looks, around, out);
                }
                out.push(self.finish(e, around, span));
                out.push(stmt(StmtKind::Return(None), span));
            }
            // `x = yield v`: the use of `x` tells whether nothing may come.
            StmtKind::Assign { targets, mut value } => {
                self.refuse(&targets.iter().collect::<Vec<_>>());
                if is_yield(&value) {
                    self.parts(&mut value, Place::Needs, around, out);
                    let none = targets.iter().all(|t| matches!(&t.kind, ExprKind::Name(n) if may_be_none(around.body, n)));
                    let value = self.send_out(value, Some(none), around, out);
                    out.push(stmt(StmtKind::Assign { targets, value }, span));
                } else {
                    self.settle(&mut value, Place::Needs, around, out);
                    out.push(stmt(StmtKind::Assign { targets, value }, span));
                }
            }
            StmtKind::Decl { kind, target, ty, value: Some(mut value) } => {
                if is_yield(&value) {
                    self.parts(&mut value, Place::Needs, around, out);
                    let optional = matches!(&ty, Some(TypeExpr { kind: TypeExprKind::Optional(_), .. }));
                    let none = if ty.is_some() { optional } else { matches!(&target.kind, ExprKind::Name(n) if may_be_none(around.body, n)) };
                    value = self.send_out(value, Some(none), around, out);
                } else {
                    self.settle(&mut value, Place::Needs, around, out);
                }
                out.push(stmt(StmtKind::Decl { kind, target, ty, value: Some(value) }, span));
            }
            StmtKind::AugAssign { op, target, mut value } => {
                self.refuse(&[&target]);
                if is_yield(&value) {
                    self.parts(&mut value, Place::Needs, around, out);
                    value = self.send_out(value, Some(false), around, out);
                } else {
                    self.settle(&mut value, Place::Needs, around, out);
                }
                out.push(stmt(StmtKind::AugAssign { op, target, value }, span));
            }
            StmtKind::While { mut cond, body, orelse } if asks(&cond) => {
                if orelse.is_some() {
                    self.refuse(&[&cond]);
                    return;
                }
                let mut inner = vec![];
                self.settle(&mut cond, Place::Tests, around, &mut inner);
                let not = Expr { span: cond.span, kind: ExprKind::Not(Box::new(cond)) };
                inner.push(stmt(StmtKind::If { branches: vec![(not, vec![stmt(StmtKind::Break, span)])], orelse: None }, span));
                self.steps(body, around, &mut inner);
                let forever = Expr { kind: ExprKind::Bool(true), span };
                out.push(stmt(StmtKind::While { cond: forever, body: inner, orelse: None }, span));
            }
            StmtKind::If { mut branches, orelse } => {
                // What a later condition waits for runs only if the earlier ones are false.
                if let Some(i) = branches.iter().skip(1).position(|b| asks(&b.0)) {
                    let rest = branches.split_off(i + 1);
                    let rest = stmt(StmtKind::If { branches: rest, orelse }, span);
                    self.step(stmt(StmtKind::If { branches, orelse: Some(vec![rest]) }, span), around, out);
                    return;
                }
                self.settle(&mut branches[0].0, Place::Tests, around, out);
                let branches = branches.into_iter().map(|(c, b)| (c, self.inner(b, around))).collect();
                let orelse = orelse.map(|b| self.inner(b, around));
                out.push(stmt(StmtKind::If { branches, orelse }, span));
            }
            StmtKind::For { target, mut iter, body, orelse } => {
                self.settle(&mut iter, Place::Needs, around, out);
                let body = self.inner(body, around);
                let orelse = orelse.map(|b| self.inner(b, around));
                out.push(stmt(StmtKind::For { target, iter, body, orelse }, span));
            }
            StmtKind::Func(_) | StmtKind::Class(_) => out.push(s),
            _ => {
                let mut waits = vec![];
                let place = if matches!(s.kind, StmtKind::Assert { .. } | StmtKind::Match { .. }) { Place::Tests } else { Place::Needs };
                exprs_mut(&mut s, &mut |e| self.settle(e, place, around, &mut waits));
                out.append(&mut waits);
                blocks_mut(&mut s, &mut |b| {
                    let inner = std::mem::take(b);
                    *b = self.inner(inner, around);
                });
                out.push(s);
            }
        }
    }

    /// Takes every `yield` out of an expression.
    fn settle(&mut self, e: &mut Expr, place: Place, around: &Around, out: &mut Block) {
        if !asks(e) {
            return;
        }
        self.parts(e, place, around, out);
        if let ExprKind::Walrus { name, value } = &mut e.kind {
            if is_yield(value) {
                let none = place == Place::Tests || place == Place::Looks && may_be_none(around.body, &name.name);
                let old = std::mem::replace(&mut **value, Expr { kind: ExprKind::None, span: e.span });
                **value = self.send_out(old, Some(none), around, out);
            }
        }
        if is_yield(e) {
            let old = std::mem::replace(e, Expr { kind: ExprKind::None, span: e.span });
            *e = self.send_out(old, Some(place != Place::Needs), around, out);
        }
    }

    /// The same for the parts of an expression. What Python evaluates before the last `yield` gets a variable.
    fn parts(&mut self, e: &mut Expr, place: Place, around: &Around, out: &mut Block) {
        let sometimes = match &e.kind {
            ExprKind::And(_, b) | ExprKind::Or(_, b) | ExprKind::Coalesce(_, b) => asks(b),
            ExprKind::Cond { then, other, .. } => asks(then) || asks(other),
            ExprKind::Compare(_, rest) => rest.iter().skip(1).any(|r| asks(&r.1)),
            ExprKind::ListComp { .. } | ExprKind::SetComp { .. } | ExprKind::DictComp { .. } | ExprKind::GenExp { .. } | ExprKind::Lambda { .. } => asks(e),
            _ => false,
        };
        if sometimes {
            self.refuse(&[&*e]);
            crate::decorate::rewrite_expr(e, &mut |x| {
                if is_yield(x) {
                    x.kind = ExprKind::None;
                }
            });
            return;
        }
        let mut last = None;
        let mut n = 0;
        each_child(e, &mut |x| {
            if asks(x) {
                last = Some(n);
            }
            n += 1;
        });
        let Some(last) = last else { return };
        let is_call = matches!(e.kind, ExprKind::Call { .. });
        let places: Vec<Place> = (0..=last).map(|i| place_in(e, i, place)).collect();
        let is_named = matches!(e.kind, ExprKind::Walrus { .. });
        let mut i = 0;
        parts_mut(e, &mut |x| {
            if i <= last {
                if is_named && is_yield(x) {
                    self.parts(x, Place::Needs, around, out);
                } else if asks(x) {
                    self.settle(x, places[i], around, out);
                } else if i < last {
                    self.keep(x, is_call && i == 0, out);
                }
            }
            i += 1;
        });
    }

    /// Evaluates an operand now, and leaves its value in its place.
    fn keep(&mut self, e: &mut Expr, called: bool, out: &mut Block) {
        match &mut e.kind {
            ExprKind::Name(_) | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None | ExprKind::Lambda { .. } => {}
            ExprKind::Attr { obj, .. } if called => self.keep(obj, false, out),
            ExprKind::Star(x) => self.keep(x, false, out),
            _ => {
                let (n, span) = (self.fresh(), e.span);
                let value = std::mem::replace(e, name(&n, span));
                out.push(stmt(StmtKind::Decl { kind: DeclKind::Var, target: name(&n, span), ty: None, value: Some(value) }, span));
            }
        }
    }

    /// The `yield` itself, and what its place gets: the value from outside. `none`: none may be meant with it;
    /// without it nobody looks at the value.
    fn send_out(&mut self, e: Expr, none: Option<bool>, _around: &Around, out: &mut Block) -> Expr {
        let span = e.span;
        let ExprKind::Call { callee, args } = e.kind else { unreachable!("a `yield`") };
        let value = args.into_iter().next().map(|a| a.value);
        let mail = |f: &str, args| call(attr(MAIL, &ident(f, span), span), args, span);
        if !matches!(&callee.kind, ExprKind::Name(n) if &**n == YIELD_FROM) {
            out.push(stmt(StmtKind::Yield(value), span));
            let how = match none {
                None => {
                    out.push(stmt(StmtKind::Expr(mail("skip", vec![])), span));
                    return Expr { kind: ExprKind::None, span };
                }
                Some(true) => "take",
                Some(false) => "need",
            };
            let n = self.fresh();
            out.push(stmt(StmtKind::Decl { kind: DeclKind::Var, target: name(&n, span), ty: None, value: Some(mail(how, vec![])) }, span));
            return name(&n, span);
        }
        // `r = yield from g`: what comes in goes on to `g`.
        let (source, x) = (self.fresh(), self.fresh());
        let made = help("source", value.into_iter().collect(), span);
        out.push(stmt(StmtKind::Decl { kind: DeclKind::Var, target: name(&source, span), ty: None, value: Some(made) }, span));
        let steps = help("steps", vec![name(&source, span)], span);
        let body = vec![
            stmt(StmtKind::Yield(Some(name(&x, span))), span),
            stmt(StmtKind::Expr(help("hand_on", vec![name(MAIL, span), name(&source, span)], span)), span),
        ];
        // Whoever closes this generator closes `g` too.
        let leave = stmt(StmtKind::Expr(help("leave", vec![name(&source, span)], span)), span);
        let each = stmt(StmtKind::For { target: name(&x, span), iter: steps, body, orelse: None }, span);
        out.push(stmt(StmtKind::Try { body: vec![each], handlers: vec![], orelse: None, finally: Some(vec![leave]) }, span));
        if none.is_none() {
            return Expr { kind: ExprKind::None, span };
        }
        help("outcome", vec![name(&source, span)], span)
    }

    /// Places where a `yield` would run only sometimes.
    fn refuse(&mut self, es: &[&Expr]) {
        for span in es.iter().filter_map(|e| first(e)) {
            self.diags.push(
                Diag::error(span, "`yield` cannot stand here: it might not be reached every time", "`yield` (`hasilkan`) tidak bisa di sini: belum tentu selalu tercapai")
                    .help("write `x = yield value` on a line of its own, and use `x` here", "tulis `x = hasilkan nilai` pada barisnya sendiri, lalu pakai `x` di sini"),
            );
        }
    }
}

/// `except GeneratorExit` occurs.
fn handles_exit(b: &Block) -> bool {
    b.iter().any(|s| {
        let named = |t: &TypeExpr| matches!(&t.kind, TypeExprKind::Name { path, .. } if path.last().is_some_and(|n| &*n.name == "GeneratorExit"));
        matches!(&s.kind, StmtKind::Try { handlers, .. } if handlers.iter().any(|h| h.types.iter().any(named))) || scan::child_blocks(s).into_iter().any(handles_exit)
    })
}

/// Functions or classes stand somewhere in the block.
fn has_functions(b: &Block) -> bool {
    b.iter().any(|s| matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) || scan::child_blocks(s).into_iter().any(has_functions))
}
