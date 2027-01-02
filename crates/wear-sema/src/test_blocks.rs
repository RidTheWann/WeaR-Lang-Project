//! `test "adds two numbers": ...` and functions called `test_...`: what `wear test` runs.
//!
//! The parser makes a function of a block, see [`TEST`]. Other commands leave it out of the program or only check it. For
//! `wear test` the file gets calls of all its tests at the end, and the program makes the one whose number is in the
//! environment: every test has a process of its own, so that it cannot disturb the others or end them.
//!
//! An `assert` that compares two values says there what they were.

use crate::argparse::{expr, text};
use crate::decorate::{call, each_block, ident, name, stmt};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::name::Name;
use wear_syntax::source::Span;

/// The status of a program whose test has passed. A test that ends the program itself has not.
pub const PASSED: i32 = 86;

pub struct Test {
    /// The text of `test "text":`, or the name of the function.
    pub name: String,
    pub span: Span,
}

fn is_block(f: &FuncDef) -> bool {
    f.name.name.starts_with(TEST)
}

fn as_test(s: &Stmt) -> Option<&Rc<FuncDef>> {
    match &s.kind {
        StmtKind::Func(f) if is_block(f) => Some(f),
        StmtKind::Func(f) if f.name.name.starts_with("test_") && f.decorators.is_empty() && f.generics.is_empty() => {
            f.params.iter().all(|p| p.default.is_some()).then_some(f)
        }
        _ => None,
    }
}

/// The tests of a file; their numbers are their places here.
pub fn list(body: &[Stmt]) -> Vec<Test> {
    let tests = body.iter().filter_map(as_test);
    tests.map(|f| Test { name: f.name.name.strip_prefix(TEST).unwrap_or(&f.name.name).to_string(), span: f.name.span }).collect()
}

/// The program is not there to be tested.
pub fn leave_out(body: &mut Block) {
    body.retain(|s| !matches!(&s.kind, StmtKind::Func(f) if is_block(f)));
}

/// Two blocks may have the same text.
pub fn own_names(body: &mut Block) {
    let blocks = body.iter_mut().filter_map(|s| match &mut s.kind {
        StmtKind::Func(f) if is_block(f) => Some(f),
        _ => None,
    });
    for (i, f) in blocks.enumerate() {
        let f = Rc::make_mut(f);
        f.name.name = format!("{TEST}{i} {}", &f.name.name[TEST.len()..]).into();
    }
}

/// Makes a program of the file that runs the test whose number it finds in the environment.
pub fn run(body: &mut Block, source: &str) {
    own_names(body);
    each_block(body, &mut |b| asserts(b, source));
    let tests: Vec<(Name, Span, bool)> = body.iter().filter_map(as_test).map(|f| (f.name.name, f.name.span, f.is_async)).collect();
    let Some(at) = body.last().map(|s| s.span) else { return };
    let waits = tests.iter().any(|t| t.2);
    if waits {
        let path = vec![ident("asyncio", Span { hi: at.lo, ..at })];
        body.insert(0, stmt(StmtKind::Import(Import::Module { path, alias: Some(ident(ASYNCIO, at)) }), Span { hi: at.lo, ..at }));
    }
    let number = "test number ";
    body.push(stmt(StmtKind::Assign { targets: vec![name(number, at)], value: call(name(NUMBER, at), vec![], at) }, at));
    let branches = tests.iter().enumerate().map(|(i, (test, span, is_async))| {
        let is_it = ExprKind::Compare(Box::new(name(number, at)), vec![(CmpOp::Eq, expr(ExprKind::Int(i as u64), at))]);
        let mut made = call(name(test, *span), vec![], *span);
        if *is_async {
            made = call(crate::decorate::attr(ASYNCIO, &ident("run", *span), *span), vec![made], *span);
        }
        (expr(is_it, at), vec![stmt(StmtKind::Expr(made), *span)])
    });
    body.push(stmt(StmtKind::If { branches: branches.collect(), orelse: None }, at));
    let passed = call(name("SystemExit", at), vec![expr(ExprKind::Int(PASSED as u64), at)], at);
    body.push(stmt(StmtKind::Raise(Some(passed), None), at));
}

const ASYNCIO: &str = "asyncio for tests";
/// The function of the library that gives the number of the test.
pub const NUMBER: &str = "__test_number";

// --------------------------------------------------------------- assertions

/// Whether the text of the program shows the value already.
fn is_plain(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None => true,
        ExprKind::Unary(_, x) => is_plain(x),
        // Their types may come from the other side.
        ExprKind::List(_) | ExprKind::Tuple(_) | ExprKind::Set(_) | ExprKind::Dict(_) | ExprKind::Lambda { .. } => true,
        ExprKind::ListComp { .. } | ExprKind::SetComp { .. } | ExprKind::DictComp { .. } | ExprKind::GenExp { .. } => true,
        _ => false,
    }
}

fn asserts(b: &mut Block, source: &str) {
    if !b.iter().any(|s| matches!(s.kind, StmtKind::Assert { .. })) {
        return;
    }
    for mut s in std::mem::take(b) {
        if let StmtKind::Assert { cond, msg } = &mut s.kind {
            explain(cond, msg, source, b);
        }
        b.push(s);
    }
}

/// `assert f(x) == 5` becomes `left = f(x)` and `assert left == 5, "f(x) == 5\n  left: " + repr(left)`.
fn explain(cond: &mut Expr, msg: &mut Option<Expr>, source: &str, before: &mut Block) {
    let span = cond.span;
    let words: Vec<&str> = source.get(span.lo as usize..span.hi as usize).unwrap_or_default().split_whitespace().collect();
    let code = words.join(" ");
    let mut parts = vec![];
    if let Some(m) = msg.take() {
        parts.push(call(name("str", m.span), vec![m.clone()], m.span));
        parts.push(text("\n  ", span));
    }
    parts.push(text(code, span));
    if let ExprKind::Compare(left, rest) = &mut cond.kind {
        // `assert x is not none` tells the rest of the function about `x`.
        let about_none = matches!(left.kind, ExprKind::None) || rest.iter().any(|r| matches!(r.1.kind, ExprKind::None));
        if let ([(op, right)], false) = (&mut rest[..], about_none) {
            let is_class = matches!(op, CmpOp::Is | CmpOp::IsNot);
            for (title, side) in [("left", &mut **left), ("right", right)] {
                if is_plain(side) || is_class {
                    continue;
                }
                let at = side.span;
                let shown = match &side.kind {
                    ExprKind::Name(_) => side.clone(),
                    _ => {
                        let var = name(&format!("{title} {}", span.lo), at);
                        let value = std::mem::replace(side, var.clone());
                        before.push(stmt(StmtKind::Assign { targets: vec![var.clone()], value }, at));
                        var
                    }
                };
                parts.push(text(if title == "left" { "\n  left:  " } else { "\n  right: " }, at));
                parts.push(call(name("repr", at), vec![shown], at));
            }
        }
    }
    let joined = parts.into_iter().reduce(|a, b| expr(ExprKind::Binary(BinOp::Add, Box::new(a), Box::new(b)), span));
    *msg = joined;
}
