//! `test "adds two numbers": ...`, functions called `test_...` and the classes of `unittest`: what `wear test` runs.
//!
//! The parser makes a function of a block, see [`TEST`]. Other commands leave it out of the program or only check it. For
//! `wear test` the file gets calls of all its tests at the end, and the program makes the one whose number is in the
//! environment: every test has a process of its own, so that it cannot disturb the others or end them. All classes of
//! `unittest` together are one test, the last one.
//!
//! What a failed `assert` tells is the business of `check/watch.rs`.

use crate::argparse::{expr, with};
use crate::decorate::{attr, call, ident, name, stmt};
use crate::scan;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::name::Name;
use wear_syntax::source::Span;

pub struct Test {
    /// The text of `test "text":`, or the name of the function.
    pub name: String,
    pub span: Span,
}

/// Functions of the library that the calls need: the number of the test, which classes and methods of `unittest` are
/// meant, and the end of a test that has passed.
pub const LIBRARY: [&str; 3] = [NUMBER, NAMES, PASSED];
const NUMBER: &str = "__test_number";
const NAMES: &str = "__test_names";
const PASSED: &str = "__test_passed";
/// Names that the program cannot use.
const ASYNCIO: &str = "asyncio for tests";
const MAIN: &str = "main of unittest";

fn is_block(f: &FuncDef) -> bool {
    f.name.name.starts_with(TEST)
}

/// A function counts if it can be called without arguments. One with a decorator and a `yield` is made for a `with`.
fn as_test(s: &Stmt) -> Option<&Rc<FuncDef>> {
    match &s.kind {
        StmtKind::Func(f) if is_block(f) => Some(f),
        StmtKind::Func(f) if f.name.name.starts_with("test_") && f.generics.is_empty() && (f.decorators.is_empty() || !scan::yields(&f.body)) => {
            f.params.iter().all(|p| p.default.is_some() || p.star).then_some(f)
        }
        _ => None,
    }
}

/// The tests of a file; their numbers are their places here.
pub fn list(body: &[Stmt]) -> Vec<Test> {
    let tests = body.iter().filter_map(as_test);
    tests.map(|f| Test { name: f.name.name.strip_prefix(TEST).unwrap_or(&f.name.name).to_string(), span: f.name.span }).collect()
}

/// What messages call the function of a block. The names of the others stay as they are.
pub fn shown(function: &str) -> Option<String> {
    let text = function.strip_prefix(TEST)?;
    Some(format!("test \"{}\"", text.split_once(' ').map_or(text, |t| t.1)))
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
pub fn run(body: &mut Block) {
    own_names(body);
    let Some(at) = body.last().map(|s| s.span) else { return };
    let unittest = Unittest::of(body);
    if let Some(u) = &unittest {
        // Its tests run when their turn comes.
        body.retain(|s| !matches!(&s.kind, StmtKind::Expr(Expr { kind: ExprKind::Call { callee, .. }, .. }) if u.is_main(callee)));
    }
    let tests: Vec<Rc<FuncDef>> = body.iter().filter_map(as_test).cloned().collect();
    let number = name("test number", at);
    let is_it = |i: usize| expr(ExprKind::Compare(Box::new(number.clone()), vec![(CmpOp::Eq, expr(ExprKind::Int(i as u64), at))]), at);
    let mut branches: Vec<(Expr, Block)> = tests.iter().enumerate().map(|(i, f)| (is_it(i), vec![made(f)])).collect();
    // Both places differ from those of all other imports.
    let mut import = |at: Span, i: Import| body.insert(0, stmt(StmtKind::Import(i), at));
    if tests.iter().any(|f| f.is_async) {
        let at = Span { hi: at.lo, ..at };
        import(at, Import::Module { path: vec![ident("asyncio", at)], alias: Some(ident(ASYNCIO, at)) });
    }
    if unittest.is_some() {
        let here = Span { lo: at.hi, ..at };
        import(here, Import::From { path: vec![ident("unittest", here)], names: vec![(ident("main", here), Some(ident(MAIN, here)))] });
        let args = vec![with("argv", call(name(NAMES, at), vec![], at)), with("__tested", expr(ExprKind::Bool(true), at))];
        let main = expr(ExprKind::Call { callee: Box::new(name(MAIN, at)), args }, at);
        branches.push((is_it(tests.len()), vec![stmt(StmtKind::Expr(main), at)]));
    }
    body.push(stmt(StmtKind::Assign { targets: vec![number.clone()], value: call(name(NUMBER, at), vec![], at) }, at));
    if !branches.is_empty() {
        body.push(stmt(StmtKind::If { branches, orelse: None }, at));
    }
    // No `raise`: later passes put classes and functions behind it, and no code may be in vain.
    body.push(stmt(StmtKind::Expr(call(name(PASSED, at), vec![], at)), at));
}

/// Calls the test.
fn made(f: &FuncDef) -> Stmt {
    let at = f.name.span;
    let made = call(name(&f.name.name, at), vec![], at);
    if f.is_async {
        return stmt(StmtKind::Expr(call(attr(ASYNCIO, &ident("run", at), at), vec![made], at)), at);
    }
    if scan::yields(&f.body) {
        // Nothing of a generator runs before somebody wants its values.
        return stmt(StmtKind::For { target: name("test step", at), iter: made, body: vec![stmt(StmtKind::Pass, at)], orelse: None }, at);
    }
    stmt(StmtKind::Expr(made), at)
}

// ---------------------------------------------------------------- unittest

/// What a file imports from `unittest`.
struct Unittest {
    modules: Vec<Name>,
    mains: Vec<Name>,
}

impl Unittest {
    fn of(body: &[Stmt]) -> Option<Unittest> {
        let mut out = None;
        for s in body {
            let StmtKind::Import(i) = &s.kind else { continue };
            let (Import::Module { path, .. } | Import::From { path, .. }) = i else { continue };
            if path.len() != 1 || &*path[0].name != "unittest" {
                continue;
            }
            let u = out.get_or_insert(Unittest { modules: vec![], mains: vec![] });
            match i {
                Import::Module { alias, .. } => u.modules.push(alias.as_ref().unwrap_or(&path[0]).name),
                Import::From { names, .. } if names.is_empty() => u.mains.push("main".into()),
                Import::From { names, .. } => u.mains.extend(names.iter().filter(|n| &*n.0.name == "main").map(|(n, alias)| alias.as_ref().unwrap_or(n).name)),
                Import::File { .. } => {}
            }
        }
        out
    }

    fn is_main(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Name(n) => self.mains.contains(n),
            ExprKind::Attr { obj, name, .. } => &*name.name == "main" && matches!(&obj.kind, ExprKind::Name(m) if self.modules.contains(m)),
            _ => false,
        }
    }
}

/// None: the file does not use `unittest`. Else `Class.method` for the tests that the file itself tells of; a class may
/// have more from a base class in another file.
pub fn list_unittest(body: &[Stmt]) -> Option<Vec<String>> {
    Unittest::of(body)?;
    let classes: Vec<&ClassDef> = body.iter().filter_map(|s| if let StmtKind::Class(c) = &s.kind { Some(&**c) } else { None }).collect();
    let base = |t: &TypeExpr| match &t.kind {
        TypeExprKind::Name { path, .. } => classes.iter().position(|c| path.len() == 1 && c.name.name == path[0].name),
        _ => None,
    };
    let mut out = vec![];
    for (i, class) in classes.iter().enumerate() {
        // The class and its base classes in this file; some of them has one from elsewhere, or it is no test class.
        let (mut all, mut next, mut foreign) = (vec![i], 0, false);
        while let Some(&c) = all.get(next) {
            next += 1;
            for t in classes[c].bases() {
                match base(t) {
                    Some(b) if !all.contains(&b) => all.push(b),
                    Some(_) => {}
                    None => foreign = true,
                }
            }
        }
        let mut names: Vec<&Name> = vec![];
        for f in all.iter().filter(|_| foreign).flat_map(|c| &classes[*c].methods) {
            if f.name.name.starts_with("test") && !names.contains(&&f.name.name) {
                names.push(&f.name.name);
            }
        }
        out.extend(names.iter().map(|n| format!("{}.{n}", class.name.name)));
    }
    Some(out)
}
