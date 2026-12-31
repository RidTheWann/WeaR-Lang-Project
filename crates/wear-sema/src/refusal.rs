//! `return NotImplemented` in the methods of operators: the other operand is of a type they do not know.
//! `==` then asks the other operand, and the two are not equal if that one does not know either. Elsewhere it is
//! Python's TypeError.

use crate::decorate::{blocks_mut, call, ident, name, stmt};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// Makes the TypeError.
pub const REFUSE: &str = "__no_operator";

/// The sign of the operator whose method this is, and whether the method belongs to its right operand.
fn sign(method: &str) -> Option<(&str, bool)> {
    let n = method.strip_prefix("__")?.strip_suffix("__")?;
    let plain = |n: &str| {
        Some(match n {
            "lt" => "<",
            "le" => "<=",
            "gt" => ">",
            "ge" => ">=",
            "add" => "+",
            "sub" => "-",
            "mul" => "*",
            "div" | "truediv" => "/",
            "floordiv" => "//",
            "mod" => "%",
            "pow" => "** or pow()",
            "matmul" => "@",
            "and" => "&",
            "or" => "|",
            "xor" => "^",
            "lshift" => "<<",
            "rshift" => ">>",
            _ => return None,
        })
    };
    plain(n).map(|s| (s, false)).or_else(|| Some((plain(n.strip_prefix('r')?)?, true)))
}

/// `return a if c else NotImplemented` becomes an `if`.
fn split(b: &mut Block) {
    for s in b {
        let choice = matches!(&s.kind, StmtKind::Return(Some(Expr { kind: ExprKind::Cond { then, other, .. }, .. })) if is_name(then) || is_name(other));
        if let (true, StmtKind::Return(Some(e))) = (choice, &mut s.kind) {
            if let ExprKind::Cond { cond, then, other } = std::mem::replace(&mut e.kind, ExprKind::None) {
                let [then, other] = [then, other].map(|x| vec![stmt(StmtKind::Return(Some(*x)), s.span)]);
                s.kind = StmtKind::If { branches: vec![(*cond, then)], orelse: Some(other) };
            }
        }
        blocks_mut(s, &mut split);
    }
}

/// `__eq__` for an object that refused to compare itself: it does not ask back.
const ASKED: &str = "__eq_asked";

pub fn run(b: &mut Block) {
    for s in b.iter_mut() {
        match &mut s.kind {
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| {
                let m = Rc::make_mut(m);
                split(&mut m.body);
                run(&mut m.body);
            }),
            StmtKind::Func(f) => run(&mut Rc::make_mut(f).body),
            _ => blocks_mut(s, &mut run),
        }
    }
    let equal = |m: &Rc<FuncDef>| &*m.name.name == "__eq__" && m.params.len() == 2;
    let refuses = |s: &Stmt| matches!(&s.kind, StmtKind::Class(c) if c.methods.iter().any(|m| equal(m) && returns_it(&m.body)));
    if b.iter().any(refuses) {
        for s in b.iter_mut() {
            let StmtKind::Class(c) = &mut s.kind else { continue };
            let Some(mut asked) = c.methods.iter().find(|m| equal(m)).cloned() else { continue };
            let m = Rc::make_mut(&mut asked);
            m.name.name = ASKED.into();
            let (me, other) = (m.params[0].name.name.clone(), m.params[1].name.name.clone());
            replace(&mut m.body, &|at| StmtKind::Return(Some(same(&me, &other, at))));
            Rc::make_mut(c).methods.push(asked);
        }
    }
    methods(b);
}

fn same(a: &str, b: &str, at: Span) -> Expr {
    Expr { kind: ExprKind::Compare(Box::new(name(a, at)), vec![(CmpOp::Is, name(b, at))]), span: at }
}

fn methods(b: &mut Block) {
    for s in b {
        if let StmtKind::Class(c) = &mut s.kind {
            for m in Rc::make_mut(c).methods.iter_mut().filter(|m| m.params.len() == 2) {
                let equal = match &*m.name.name {
                    "__eq__" => Some(false),
                    "__ne__" => Some(true),
                    _ => None,
                };
                if equal.is_none() && sign(&m.name.name).is_none() || !returns_it(&m.body) {
                    continue;
                }
                let (me, other) = (m.params[0].name.name.clone(), m.params[1].name.name.clone());
                let method = m.name.name.clone();
                replace(&mut Rc::make_mut(m).body, &|at| match (equal, sign(&method)) {
                    (Some(known), _) => {
                        let mut answer = Expr { kind: ExprKind::Bool(known), span: at };
                        if !known {
                            answer = same(&me, &other, at);
                            let get = ExprKind::Attr { obj: Box::new(name(&other, at)), name: ident(ASKED, at), optional: false };
                            let has = call(name(crate::reflect::HAS, at), vec![name(&other, at), Expr { kind: ExprKind::Str(ASKED.into()), span: at }], at);
                            let ask = call(Expr { kind: get, span: at }, vec![name(&me, at)], at);
                            answer = Expr { kind: ExprKind::Cond { cond: Box::new(has), then: Box::new(ask), other: Box::new(answer) }, span: at };
                        }
                        StmtKind::Return(Some(answer))
                    }
                    (_, found) => {
                        let (sign, right) = found.unwrap_or(("", false));
                        let kind = |n: &str| Expr {
                            kind: ExprKind::Attr { obj: Box::new(call(name("type", at), vec![name(n, at)], at)), name: ident("__name__", at), optional: false },
                            span: at,
                        };
                        let (a, b) = if right { (&other, &me) } else { (&me, &other) };
                        let text = Expr { kind: ExprKind::Str(sign.into()), span: at };
                        StmtKind::Raise(Some(call(name(REFUSE, at), vec![text, kind(a), kind(b)], at)), None)
                    }
                });
            }
        }
    }
}

fn is_name(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Name(n) if &**n == "NotImplemented")
}

fn is_it(s: &Stmt) -> bool {
    matches!(&s.kind, StmtKind::Return(Some(e)) if is_name(e))
}

fn returns_it(b: &Block) -> bool {
    b.iter().any(|s| is_it(s) || crate::scan::child_blocks(s).into_iter().any(returns_it))
}

/// The method says about some operands that it does not know them.
pub fn refuses(f: &FuncDef) -> bool {
    fn block(b: &Block) -> bool {
        b.iter().any(|s| {
            let here = matches!(&s.kind, StmtKind::Raise(Some(Expr { kind: ExprKind::Call { callee, .. }, .. }), _)
                if matches!(&callee.kind, ExprKind::Name(n) if &**n == REFUSE));
            here || crate::scan::child_blocks(s).into_iter().any(block)
        })
    }
    block(&f.body)
}

fn replace(b: &mut Block, with: &dyn Fn(Span) -> StmtKind) {
    for s in b {
        if is_it(s) {
            *s = stmt(with(s.span), s.span);
        }
        blocks_mut(s, &mut |b| replace(b, with));
    }
}
