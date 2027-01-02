//! Python's `unittest` finds test classes and methods while the program runs; here the compiler does it.
//! In a module that imports it, each class made from `TestCase` gets a function with its tests:
//!
//! ```text
//! class TestAdd(unittest.TestCase):         def suite() -> _Suite:
//!     def setUp(self): self.x = 1      =>       return _Suite("__main__.TestAdd",
//!     def test_one(self): ...                       [_Test("test_one", ..., (a) => { t = TestAdd(); a.begin(t); t.test_one() })])
//! ```
//!
//! `unittest.main()` is given these suites. `setUp` becomes `__init__`, because only there an object gets
//! its fields; each test has an object of its own anyway. What `setUpClass` stores in `cls` are the fields
//! of a hidden object. `with self.assertRaises(E) as cm:` becomes `try`/`except`, so `cm.exception` is an E.

use crate::argparse::{expr, field, lambda, method_call, text, with};
use crate::decorate::{blocks_mut, call, exprs_mut, ident, method, name, named_type, param, parts_mut, stmt};
use crate::imported::{self, Imported};
use crate::modules::ModId;
use crate::scan::Name;
use std::collections::BTreeMap;
use wear_syntax::map::HashMap;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

const LIB: &str = "unittest.lib";
/// The caught error in the code made here.
const ERROR: &str = "unittest.error";

struct Test {
    doc: Doc,
    /// What gives the reason not to run it.
    skip: Vec<Expr>,
    fails: bool,
}

struct Class {
    base: Option<Name>,
    tests: BTreeMap<Name, Test>,
    skip: Vec<Expr>,
    /// Names that `setUpClass` stores in the class.
    shared: Vec<Name>,
    up: bool,
    down: bool,
    span: Span,
}

struct Pass<'a> {
    lib: Imported,
    /// `__main__` or the name of the module.
    module: &'a str,
    classes: BTreeMap<Name, Class>,
    /// Classes of the program, also those without tests.
    own: Vec<Name>,
    diags: &'a mut Vec<Diag>,
    /// Test class around, and its class parameter.
    class: Option<Name>,
    cls: Option<Name>,
    /// Variables with the parameters of the `subTest` blocks around.
    subs: Vec<Name>,
}

fn library(n: &str, span: Span) -> Expr {
    field(name(LIB, span), n, span)
}
fn hidden(class: &str, what: &str) -> String {
    format!("{class}.{what}")
}
fn assign(target: Expr, value: Expr) -> Stmt {
    let span = value.span;
    stmt(StmtKind::Assign { targets: vec![target], value }, span)
}
fn run(e: Expr) -> Stmt {
    let span = e.span;
    stmt(StmtKind::Expr(e), span)
}
fn function(n: &str, ret: Option<TypeExpr>, body: impl Into<Code>, span: Span) -> Stmt {
    let mut f = method(n, vec![], None, body, span);
    Rc::make_mut(&mut f).ret = ret;
    stmt(StmtKind::Func(f), span)
}
fn path(e: &Expr) -> Option<Vec<Ident>> {
    match &e.kind {
        ExprKind::Name(n) => Some(vec![ident(n.clone(), e.span)]),
        ExprKind::Attr { obj, name, optional: false } => {
            let mut p = path(obj)?;
            p.push(name.clone());
            Some(p)
        }
        _ => None,
    }
}
fn is_name(e: &Expr, wanted: &str) -> bool {
    matches!(&e.kind, ExprKind::Name(n) if &**n == wanted)
}
/// The `f` of `super().f()`.
fn super_call(e: &Expr) -> Option<&str> {
    let ExprKind::Call { callee, .. } = &e.kind else { return None };
    let ExprKind::Attr { obj, name, .. } = &callee.kind else { return None };
    match &obj.kind {
        ExprKind::Call { callee, .. } if is_name(callee, "super") => Some(&name.name),
        _ => None,
    }
}
fn calls_super(b: &Block, method: &str) -> bool {
    b.iter().any(|s| matches!(&s.kind, StmtKind::Expr(e) if super_call(e) == Some(method)))
}
/// The method and arguments of `self.method(...)`.
fn on_self<'e>(e: &'e Expr) -> Option<(&'e str, &'e [Arg])> {
    let ExprKind::Call { callee, args } = &e.kind else { return None };
    match &callee.kind {
        ExprKind::Attr { obj, name, .. } if is_name(obj, "self") => Some((&name.name, args)),
        _ => None,
    }
}

pub fn pass(ast: &mut Module, imports: &mut HashMap<Span, ModId>, module: &str, diags: &mut Vec<Diag>) {
    let Some((lib, id, at)) = imported::find(ast, imports, "unittest", &["TestCase", "TestLoader", "defaultTestLoader", "main", "skip", "skipIf", "skipUnless", "expectedFailure"]) else {
        return;
    };
    let mut p = Pass { lib, module, classes: BTreeMap::new(), own: vec![], diags, class: None, cls: None, subs: vec![] };
    p.own = ast.body.iter().filter_map(|s| if let StmtKind::Class(c) = &s.kind { Some(c.name.name.clone()) } else { None }).collect();
    loop {
        let before = p.classes.len();
        for s in &mut ast.body {
            if let StmtKind::Class(c) = &mut s.kind {
                p.collect(c);
            }
        }
        if p.classes.len() == before {
            break;
        }
    }
    let has = |ast: &Module, wanted: &str| ast.body.iter().any(|s| matches!(&s.kind, StmtKind::Func(f) if &*f.name.name == wanted));
    let modules = ["setUpModule", "tearDownModule"].map(|n| has(ast, n));
    let mut body = std::mem::take(&mut ast.body);
    let mut made = vec![];
    for s in &mut body {
        if let StmtKind::Class(c) = &mut s.kind {
            p.test_class(Rc::make_mut(c), &mut made);
        }
    }
    p.block(&mut body);
    for (n, c) in &p.classes {
        made.push(p.suite(n, c));
    }
    p.suites(&mut body, &modules);
    // Not at the end, where `sys.exit(...)` may stand.
    ast.body = made;
    ast.body.append(&mut body);
    imported::add(ast, imports, "unittest", LIB, id, at);
}

impl Pass<'_> {
    /// Takes the decorators that belong to `unittest`: what gives the reasons to skip, and `expectedFailure`.
    fn decorators(&self, ds: &mut Vec<Decorator>) -> (Vec<Expr>, bool) {
        let mut skip = vec![];
        let mut fails = false;
        ds.retain(|d| {
            let (callee, args) = match &d.expr.kind {
                ExprKind::Call { callee, args } => (&**callee, &args[..]),
                _ => (&d.expr, &[][..]),
            };
            let span = d.span;
            let truth = |b| expr(ExprKind::Bool(b), span);
            let value = |i: usize| args.get(i).map_or(text("", span), |a: &Arg| a.value.clone());
            let (cond, reason) = match self.lib.real(callee) {
                Some("skip") => (truth(true), value(0)),
                Some("skipIf") => (call(name("bool", span), vec![value(0)], span), value(1)),
                Some("skipUnless") => {
                    let cond = call(name("bool", span), vec![value(0)], span);
                    (expr(ExprKind::Not(Box::new(cond)), span), value(1))
                }
                Some("expectedFailure") => {
                    fails = true;
                    return false;
                }
                _ => return true,
            };
            skip.push(call(library("_skip_if", span), vec![cond, reason], span));
            false
        });
        (skip, fails)
    }

    fn collect(&mut self, c: &mut Rc<ClassDef>) {
        if self.classes.contains_key(&c.name.name) {
            return;
        }
        let paths: Vec<&[Ident]> = c.bases().filter_map(|b| if let TypeExprKind::Name { path, .. } = &b.kind { Some(&path[..]) } else { None }).collect();
        let own = paths.iter().find(|p| matches!(p, [n] if self.classes.contains_key(&n.name)));
        if own.is_none() && !paths.iter().any(|p| self.lib.real_type(p) == Some("TestCase")) {
            return;
        }
        let base = own.map(|p| p[0].name.clone());
        let c = Rc::make_mut(c);
        let (skip, _) = self.decorators(&mut c.decorators);
        let mut tests = BTreeMap::new();
        let mut shared = vec![];
        for m in &mut c.methods {
            let m = Rc::make_mut(m);
            let (skip, fails) = self.decorators(&mut m.decorators);
            if m.name.name.starts_with("test") {
                tests.insert(m.name.name.clone(), Test { doc: m.doc.clone().unwrap_or_default(), skip, fails });
            }
            if &*m.name.name == "setUpClass" {
                if let Some(cls) = m.cls.clone() {
                    stored(&mut m.body, &cls.name, &mut shared);
                }
            }
        }
        let has = |n: &str| c.methods.iter().any(|m| &*m.name.name == n);
        let class = Class { base, tests, skip, shared, up: has("setUpClass"), down: has("tearDownClass"), span: c.name.span };
        self.classes.insert(c.name.name.clone(), class);
    }

    /// The class itself and the test classes it is made from.
    fn line(&self, class: &str) -> Vec<(&Name, &Class)> {
        let mut out = vec![];
        let mut next = self.classes.get_key_value(class);
        while let Some((n, c)) = next {
            // A class that is made from itself is an error that is found later.
            if out.len() > self.classes.len() {
                break;
            }
            out.push((n, c));
            next = c.base.as_ref().and_then(|b| self.classes.get_key_value(b));
        }
        out
    }

    fn test_class(&mut self, c: &mut ClassDef, made: &mut Block) {
        let Some(class) = self.classes.get(&c.name.name) else { return };
        let (span, direct, shared) = (class.span, class.base.is_none(), class.shared.clone());
        c.fields.retain(|f| !shared.contains(&f.name.name));

        // Fields that `TestCase` has already get their value when the object is made.
        let mut first = vec![];
        c.fields.retain(|f| {
            let known = matches!(&*f.name.name, "maxDiff" | "longMessage");
            if let (true, Some(v)) = (known, &f.default) {
                first.push(assign(field(name("self", span), &f.name.name, f.name.span), v.clone()));
            }
            !known
        });
        let has_init = c.methods.iter().any(|m| &*m.name.name == "__init__");
        if !first.is_empty() && !has_init && !c.methods.iter().any(|m| &*m.name.name == "setUp") {
            let up = method("setUp", vec![param("self", None, span)], None, vec![run(super_of("setUp", span))], span);
            c.methods.insert(0, up);
        }
        for m in &mut c.methods {
            if &*m.name.name != "setUp" || has_init {
                continue;
            }
            let m = Rc::make_mut(m);
            m.name.name = "__init__".into();
            m.decorators.clear();
            let after = first.drain(..);
            if direct && !calls_super(&m.body, "setUp") {
                m.body.insert(0, run(super_of("setUp", span)));
            }
            let at = m.body.iter().position(|s| matches!(&s.kind, StmtKind::Expr(e) if super_call(e) == Some("setUp"))).map_or(0, |i| i + 1);
            m.body.splice(at..at, after);
            for s in &mut m.body {
                if matches!(&s.kind, StmtKind::Expr(e) if super_call(e) == Some("setUp")) {
                    *s = run(super_of("__init__", s.span));
                }
            }
        }

        // `setUpClass` and `tearDownClass` are functions.
        let whole = c.name.name.clone();
        let own: Vec<Rc<FuncDef>> = c.methods.extract_if(.., |m| m.cls.is_some() && matches!(&*m.name.name, "setUpClass" | "tearDownClass")).collect();
        for m in own {
            let mut m = Rc::unwrap_or_clone(m);
            let n = m.name.name.clone();
            let cls = m.cls.take().map(|c| c.name);
            for s in &mut m.body {
                if matches!(&s.kind, StmtKind::Expr(e) if super_call(e) == Some(&*n)) {
                    let base = self.line(&whole).into_iter().skip(1).find(|(_, c)| if &*n == "setUpClass" { c.up } else { c.down }).map(|(b, _)| b.clone());
                    *s = base.map_or(stmt(StmtKind::Pass, s.span), |b| run(call(name(&hidden(&b, &n), s.span), vec![], s.span)));
                }
            }
            if &*n == "setUpClass" && !shared.is_empty() {
                // `cls.db` is a field here.
                let mut body = m.body;
                for s in &mut body {
                    rename_in(s, &mut |e| {
                        if let (ExprKind::Attr { obj, name: f, .. }, Some(cls)) = (&mut e.kind, &cls) {
                            if is_name(obj, cls) && shared.contains(&f.name) {
                                **obj = name("self", obj.span);
                            }
                        }
                    });
                    rename_in(s, &mut |e| {
                        if cls.as_ref().is_some_and(|c| is_name(e, c)) {
                            *e = name(&whole, e.span);
                        }
                    });
                }
                let holder = ident(hidden(&whole, "class"), span);
                let var = name(&hidden(&whole, "shared"), span);
                let ty = named_type(&holder.name, span);
                let ty = TypeExpr { kind: TypeExprKind::Optional(Box::new(ty)), span };
                let none = expr(ExprKind::None, span);
                made.push(stmt(StmtKind::Decl { kind: DeclKind::Bare, target: var.clone(), ty: Some(ty), value: Some(none) }, span));
                made.push(stmt(
                    StmtKind::Class(Rc::new(ClassDef {
                        name: holder.clone(),
                        generics: vec![],
                        protocol: false,
                        is_struct: false,
                        base: None,
                        more: vec![],
                        unsaid: vec![],
                        options: vec![],
                        fields: vec![],
                        consts: vec![],
                        methods: vec![method("__init__", vec![param("self", None, span)], None, body, span)],
                        decorators: vec![],
                        doc: None,
                        span,
                    })),
                    span,
                ));
                let ExprKind::Name(v) = &var.kind else { continue };
                let global = stmt(StmtKind::Global(vec![ident(v.clone(), span)]), span);
                m.body = vec![global, assign(var, call(name(&holder.name, span), vec![], span))].into();
            }
            let mut f = function(&hidden(&whole, &n), None, m.body, m.span);
            self.class = Some(whole.clone());
            self.cls = cls;
            if let StmtKind::Func(f) = &mut f.kind {
                self.block(&mut Rc::make_mut(f).body);
            }
            self.class = None;
            self.cls = None;
            made.push(f);
        }
    }

    // ------------------------------------------------------------- statements

    fn block(&mut self, b: &mut Block) {
        let mut old = std::mem::take(b).into_iter();
        while let Some(mut s) = old.next() {
            match self.with_block(&s) {
                Some((e, what)) => {
                    let (enter, try_) = (old.next(), old.nth(1));
                    let target = match enter {
                        Some(Stmt { kind: StmtKind::Assign { mut targets, .. }, .. }) => targets.pop(),
                        _ => None,
                    };
                    let Some(Stmt { kind: StmtKind::Try { body, .. }, .. }) = try_ else { continue };
                    let StmtKind::Assign { targets, .. } = &s.kind else { continue };
                    let ExprKind::Name(var) = &targets[0].kind else { continue };
                    let var = var.clone();
                    if what == "subTest" { self.sub_test(&e, &var, body, b) } else { self.raises(&e, target, &var, Ok(body), b) }
                    continue;
                }
                None => {}
            }
            if let StmtKind::Expr(e) = &s.kind {
                if self.class.is_some() && matches!(on_self(e), Some(("assertRaises" | "assertRaisesRegex", _))) {
                    let e = e.clone();
                    self.raises(&e, None, &format!("unittest.raises{}", e.span.lo).into(), Err(()), b);
                    continue;
                }
            }
            exprs_mut(&mut s, &mut |e| self.expr(e));
            match &mut s.kind {
                // A failed `assert` would end the whole program.
                StmtKind::Assert { cond, msg } => {
                    let cond = expr(ExprKind::Not(Box::new(cond.clone())), cond.span);
                    let msg = msg.clone().map_or(text("", s.span), |m| call(name("str", m.span), vec![m.clone()], m.span));
                    let error = call(name("AssertionError", s.span), vec![msg], s.span);
                    let raise = stmt(StmtKind::Raise(Some(error), None), s.span);
                    s.kind = StmtKind::If { branches: vec![(cond, vec![raise])], orelse: None };
                }
                StmtKind::Func(f) => self.block(&mut Rc::make_mut(f).body),
                StmtKind::Class(c) => {
                    let c = Rc::make_mut(c);
                    let outer = self.class.take();
                    self.class = self.classes.contains_key(&c.name.name).then(|| c.name.name.clone());
                    for m in &mut c.methods {
                        let m = Rc::make_mut(m);
                        self.cls = m.cls.as_ref().map(|c| c.name.clone());
                        self.block(&mut m.body);
                    }
                    self.cls = None;
                    self.class = outer;
                }
                _ => blocks_mut(&mut s, &mut |b| self.block(b)),
            }
            b.push(s);
        }
    }

    /// The parser has made four statements from `with self.assertRaises(...):`; this is the first.
    fn with_block(&self, s: &Stmt) -> Option<(Expr, &'static str)> {
        self.class.as_ref()?;
        let StmtKind::Assign { targets, value } = &s.kind else { return None };
        if !matches!(&targets[0].kind, ExprKind::Name(n) if n.starts_with("__with")) {
            return None;
        }
        let what = match on_self(value)?.0 {
            "subTest" => "subTest",
            "assertRaises" | "assertRaisesRegex" => "raises",
            _ => return None,
        };
        Some((value.clone(), what))
    }

    /// `body` is that of the `with`; without one the call has the function and its arguments.
    fn raises(&mut self, e: &Expr, target: Option<Expr>, var: &Name, body: Result<Block, ()>, out: &mut Block) {
        let span = e.span;
        let Some((what, args)) = on_self(e) else { return };
        let regex = what == "assertRaisesRegex";
        let msg = args.iter().find(|a| a.name.as_ref().is_some_and(|n| &*n.name == "msg")).map(|a| a.value.clone());
        let mut plain: Vec<Arg> = args.iter().filter(|a| a.name.as_ref().is_none_or(|n| body.is_err() && &*n.name != "msg")).cloned().collect();
        let count = 1 + usize::from(regex);
        let enough = if body.is_ok() { plain.len() == count } else { plain.len() > count };
        if !enough {
            self.diags.push(
                Diag::error(span, format!("this use of `{what}` is not possible"), format!("pemakaian `{what}` seperti ini tidak bisa")).help(
                    format!("write `with self.{what}(ValueError{}):` or give a function and its arguments", if regex { ", \"pattern\"" } else { "" }),
                    format!("tulis `with self.{what}(ValueError{}):` atau beri fungsi dan argumennya", if regex { ", \"pola\"" } else { "" }),
                ),
            );
            return;
        }
        let rest = plain.split_off(count);
        let regex = if regex { plain.pop().map(|a| call(library("_pattern", span), vec![a.value], span)) } else { None };
        let errors: Vec<Expr> = match plain.remove(0).value {
            Expr { kind: ExprKind::Tuple(es), .. } => es,
            e => vec![e],
        };
        let types: Option<Vec<TypeExpr>> = errors.iter().map(|e| Some(TypeExpr { kind: TypeExprKind::Name { path: path(e)?, args: vec![] }, span: e.span })).collect();
        let Some(types) = types else {
            self.diags.push(
                Diag::error(errors[0].span, "the error type must be known here", "jenis error harus diketahui di sini")
                    .help("write the name of a class, or several as `(ValueError, KeyError)`", "tulis nama kelas, atau beberapa seperti `(ValueError, KeyError)`"),
            );
            return;
        };
        let (caught, shown) = match &errors[..] {
            [one] => (one.clone(), path(one).and_then(|p| p.last().map(|n| n.name.to_string())).unwrap_or_default()),
            all => (name("Error", span), self.class_text(all)),
        };
        let shown = match rest.first().map(|f| path(&f.value)) {
            Some(f) => format!("{shown} not raised by {}", f.and_then(|p| p.last().map(|n| n.name.to_string())).unwrap_or("<lambda>".into())),
            None => format!("{shown} not raised"),
        };
        let class = expr(ExprKind::Index { obj: Box::new(library("_Raises", span)), index: Box::new(caught) }, span);
        let mut holder = call(class, vec![text(shown, span)], span);
        if let ExprKind::Call { args, .. } = &mut holder.kind {
            args.extend(regex.map(|r| with("regex", r)));
            args.extend(msg.map(|m| with("msg", m)));
        }
        out.push(assign(name(var, span), holder));
        // The next block may use the same name for errors of another type.
        out.extend(target.map(|t| stmt(StmtKind::Decl { kind: DeclKind::Var, target: t, ty: None, value: Some(name(var, span)) }, span)));
        let mut body = body.unwrap_or_else(|()| {
            let mut rest = rest.into_iter();
            let callee = Box::new(rest.next().map_or(expr(ExprKind::None, span), |a| a.value));
            vec![run(expr(ExprKind::Call { callee, args: rest.collect() }, span))]
        });
        self.block(&mut body);
        let got = run(method_call(name(var, span), "__got", vec![name(ERROR, span)], span));
        let handlers = vec![Handler { types, name: Some(ident(ERROR, span)), body: vec![got], span }];
        out.push(stmt(StmtKind::Try { body, handlers, orelse: None, finally: None }, span));
        out.push(run(method_call(name(var, span), "__check", vec![], span)));
    }

    fn sub_test(&mut self, e: &Expr, var: &Name, mut body: Block, out: &mut Block) {
        let span = e.span;
        let Some((_, args)) = on_self(e) else { return };
        // The message has an empty name.
        let entries = args.iter().map(|a| {
            let n = a.name.as_ref().map_or("", |n| if &*n.name == "msg" { "" } else { &n.name });
            let shown = call(name(if n.is_empty() { "str" } else { "repr" }, span), vec![a.value.clone()], span);
            expr(ExprKind::Tuple(vec![text(n, span), shown]), span)
        });
        let mut params = vec![expr(ExprKind::List(entries.collect()), span)];
        params.extend(self.subs.last().map(|outer| name(outer, span)));
        out.push(assign(name(var, span), call(library("_params", span), params, span)));
        self.subs.push(var.clone());
        self.block(&mut body);
        self.subs.pop();
        let failed = run(method_call(name("self", span), "__sub_failed", vec![name(var, span), name(ERROR, span)], span));
        let handlers = vec![Handler { types: vec![], name: Some(ident(ERROR, span)), body: vec![failed], span }];
        out.push(stmt(StmtKind::Try { body, handlers, orelse: None, finally: None }, span));
    }

    // ------------------------------------------------------------ expressions

    fn expr(&mut self, e: &mut Expr) {
        parts_mut(e, &mut |x| self.expr(x));
        let span = e.span;
        if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &mut e.kind {
            self.block(Rc::make_mut(b));
        }
        let Some(class) = self.class.clone() else { return };
        if let Some((what, args)) = on_self(e) {
            match (what, args) {
                ("assertIsInstance" | "assertNotIsInstance", [x, c, rest @ ..]) => {
                    let classes: Vec<Expr> = match &c.value.kind {
                        ExprKind::Tuple(cs) => cs.clone(),
                        _ => vec![c.value.clone()],
                    };
                    let shown = if classes.len() > 1 { self.class_text(&classes) } else { self.class_text(&classes[..1]).trim_matches(['(', ')', ',']).to_string() };
                    let test = call(name("isinstance", span), vec![name("x", span), c.value.clone()], span);
                    let test = lambda(vec![param("x", None, span)], LambdaBody::Expr(Box::new(test)), span);
                    let wanted = expr(ExprKind::Bool(what == "assertIsInstance"), span);
                    let mut new = method_call(name("self", span), "__instance", vec![x.value.clone(), test, wanted, text(shown, span)], span);
                    if let ExprKind::Call { args, .. } = &mut new.kind {
                        args.extend(rest.iter().cloned());
                    }
                    *e = new;
                }
                ("assertRaises" | "assertRaisesRegex", _) => {
                    let mut none = vec![];
                    // Only for its message.
                    let e = Expr { kind: ExprKind::Call { callee: Box::new(field(name("self", span), what, span)), args: vec![] }, span };
                    self.raises(&e, None, &"".into(), Err(()), &mut none);
                }
                _ => {}
            }
            return;
        }
        // `self.db`, `cls.db` and `TestDb.db` of `setUpClass`
        if let ExprKind::Attr { obj, name: f, .. } = &mut e.kind {
            let ExprKind::Name(n) = &obj.kind else { return };
            let of = if &**n == "self" || self.cls.as_ref() == Some(n) { class.clone() } else { n.clone() };
            let found = self.line(&of).into_iter().find(|(_, c)| c.shared.contains(&f.name)).map(|(n, _)| hidden(n, "shared"));
            if let Some(var) = found {
                **obj = expr(ExprKind::Unwrap(Box::new(name(&var, obj.span))), obj.span);
            }
        }
        if let (ExprKind::Name(n), Some(cls)) = (&e.kind, &self.cls) {
            if n == cls {
                *e = name(&class, span);
            }
        }
    }

    /// `(<class 'int'>, <class '__main__.Dog'>)`
    fn class_text(&self, classes: &[Expr]) -> String {
        let one = |e: &Expr| {
            let p = path(e).unwrap_or_default();
            let n: Vec<&str> = p.iter().map(|n| &*n.name).collect();
            let own = matches!(&p[..], [n] if self.own.contains(&n.name));
            format!("<class '{}{}'>", if own { format!("{}.", self.module) } else { String::new() }, n.join("."))
        };
        let all: Vec<String> = classes.iter().map(one).collect();
        format!("({}{})", all.join(", "), if all.len() == 1 { "," } else { "" })
    }

    // ----------------------------------------------------------------- suites

    fn suite(&self, class: &Name, c: &Class) -> Stmt {
        let span = c.span;
        let line = self.line(class);
        let owner = format!("{}.{class}", self.module);
        let mut tests: BTreeMap<&Name, &Test> = BTreeMap::new();
        for (_, c) in line.iter().rev() {
            tests.extend(&c.tests);
        }
        let class_skip: Vec<Expr> = line.iter().flat_map(|(_, c)| c.skip.clone()).collect();
        let tests = tests.into_iter().map(|(n, t)| {
            let object = || name("t", span);
            let body = vec![
                assign(object(), call(name(class, span), vec![], span)),
                run(method_call(name("a", span), "begin", vec![object()], span)),
                run(method_call(object(), n, vec![], span)),
            ];
            let attempt = TypeExpr { kind: TypeExprKind::Name { path: vec![ident(LIB, span), ident("_Attempt", span)], args: vec![] }, span };
            let go = lambda(vec![param("a", Some(attempt), span)], LambdaBody::Block(Rc::new(body)), span);
            let mut made = call(library("_Test", span), vec![text(n.clone(), span), text(&*owner, span), text(&*t.doc, span), go], span);
            if let ExprKind::Call { args, .. } = &mut made.kind {
                let skip: Vec<Expr> = class_skip.iter().chain(&t.skip).cloned().collect();
                if !skip.is_empty() {
                    let first = call(library("_first", span), vec![expr(ExprKind::List(skip), span)], span);
                    args.push(with("skip", lambda(vec![], LambdaBody::Expr(Box::new(first)), span)));
                }
                if t.fails {
                    args.push(with("fails", expr(ExprKind::Bool(true), span)));
                }
            }
            made
        });
        let tests = expr(ExprKind::List(tests.collect()), span);
        let mut made = call(library("_Suite", span), vec![text(&*owner, span), tests], span);
        if let ExprKind::Call { args, .. } = &mut made.kind {
            let find = |has: &dyn Fn(&Class) -> bool, n: &str| line.iter().find(|(_, c)| has(c)).map(|(b, _)| name(&hidden(b, n), span));
            args.extend(find(&|c| c.up, "setUpClass").map(|f| with("up", f)));
            args.extend(find(&|c| c.down, "tearDownClass").map(|f| with("down", f)));
        }
        let ty = TypeExpr { kind: TypeExprKind::Name { path: vec![ident(LIB, span), ident("_Suite", span)], args: vec![] }, span };
        function(&hidden(class, "suite"), Some(ty), vec![stmt(StmtKind::Return(Some(made)), span)], span)
    }

    /// Gives `unittest.main()` and the loaders the suites.
    fn suites(&self, body: &mut Block, modules: &[bool; 2]) {
        for s in body {
            rename_in(s, &mut |e| {
                let span = e.span;
                let of = |n: &str| call(name(&hidden(n, "suite"), span), vec![], span);
                let ExprKind::Call { callee, args } = &mut e.kind else { return };
                let test_class = |e: &Expr| match &e.kind {
                    ExprKind::Name(n) if self.classes.contains_key(n) => Some(n.clone()),
                    _ => None,
                };
                if self.lib.real(callee) == Some("main") {
                    args.push(with("__suites", expr(ExprKind::List(self.classes.keys().map(|n| of(n)).collect()), span)));
                    for (has, arg, f) in [(modules[0], "__up", "setUpModule"), (modules[1], "__down", "tearDownModule")] {
                        if has {
                            args.push(with(arg, name(f, span)));
                        }
                    }
                    return;
                }
                match &callee.kind {
                    ExprKind::Attr { name: n, .. } if &*n.name == "loadTestsFromTestCase" => {
                        for a in args {
                            if let Some(c) = test_class(&a.value) {
                                a.value = of(&c);
                            }
                        }
                    }
                    // `TestAdd("test_one")`
                    ExprKind::Name(_) => {
                        if let (Some(c), [one]) = (test_class(callee), &args[..]) {
                            *e = method_call(of(&c), "__only", vec![one.value.clone()], span);
                        }
                    }
                    _ => {}
                }
            });
        }
    }
}

fn super_of(f: &str, span: Span) -> Expr {
    method_call(call(name("super", span), vec![], span), f, vec![], span)
}

/// The names in `cls.name = ...`
fn stored(b: &mut Block, cls: &str, out: &mut Vec<Name>) {
    for s in b {
        let targets = match &s.kind {
            StmtKind::Assign { targets, .. } => &targets[..],
            StmtKind::Decl { target, .. } => std::slice::from_ref(target),
            _ => &[],
        };
        for t in targets {
            let parts = match &t.kind {
                ExprKind::Tuple(ts) => &ts[..],
                _ => std::slice::from_ref(t),
            };
            for t in parts {
                if let ExprKind::Attr { obj, name, .. } = &t.kind {
                    if is_name(obj, cls) && !out.contains(&name.name) {
                        out.push(name.name.clone());
                    }
                }
            }
        }
        blocks_mut(s, &mut |b| stored(b, cls, out));
    }
}

/// Calls `f` for every expression in a statement, inner ones first, also in functions and classes.
fn rename_in(s: &mut Stmt, f: &mut dyn FnMut(&mut Expr)) {
    fn walk(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
        parts_mut(e, &mut |x| walk(x, f));
        if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &mut e.kind {
            Rc::make_mut(b).iter_mut().for_each(|s| rename_in(s, f));
        }
        f(e);
    }
    exprs_mut(s, &mut |e| walk(e, f));
    match &mut s.kind {
        StmtKind::Func(d) => Rc::make_mut(d).body.iter_mut().for_each(|s| rename_in(s, f)),
        StmtKind::Class(c) => {
            for m in &mut Rc::make_mut(c).methods {
                Rc::make_mut(m).body.iter_mut().for_each(|s| rename_in(s, f));
            }
        }
        _ => blocks_mut(s, &mut |b| b.iter_mut().for_each(|s| rename_in(s, f))),
    }
}
