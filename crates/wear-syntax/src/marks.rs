//! What occurs in the code of a function.
//!
//! There are some dozens of passes over a program, and most of them look for something that few functions have: a
//! lambda, a `global`, a function inside. [`Code::marks`] tells them where there is nothing to look for. The marks of a
//! function are found when somebody first asks, and forgotten when somebody may change its code.

use crate::ast::*;
use crate::scan::children;
use std::ops::{BitOr, BitOrAssign};

/// A set of things that may occur in code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mark(u32);

impl Mark {
    /// A function with a name.
    pub const FUNC: Mark = Mark(1);
    /// `class`, `enum`, `extend`
    pub const TYPE: Mark = Mark(1 << 1);
    /// A declaration with a type: `x: int = 1`
    pub const TYPED: Mark = Mark(1 << 2);
    /// `global` and `nonlocal`
    pub const GLOBAL: Mark = Mark(1 << 3);
    /// `for` and `match`, which give values to names.
    pub const BINDS: Mark = Mark(1 << 4);
    /// `yield` and `yield from`
    pub const YIELD: Mark = Mark(1 << 5);
    /// `return` with a value
    pub const RESULT: Mark = Mark(1 << 6);
    pub const TRY: Mark = Mark(1 << 7);
    pub const LAMBDA: Mark = Mark(1 << 8);
    /// `int(x)`, `round(x)`
    pub const TO_INT: Mark = Mark(1 << 9);
    /// `dict(a=1)`, `d.update(a=1)`
    pub const NAMED_ITEMS: Mark = Mark(1 << 10);
    /// A function inside has a default value that is more than a literal, or a `NamedTuple` has one for a field.
    pub const DEFAULT: Mark = Mark(1 << 11);
    /// An attribute of something else than an object called `self` gets a value.
    pub const ATTR_SET: Mark = Mark(1 << 12);
    pub const IMPORT: Mark = Mark(1 << 13);
    /// `f(x) if ok else None` and `[f(x) for x in xs]` as statements
    pub const EFFECT: Mark = Mark(1 << 14);
    /// `name := value`
    pub const WALRUS: Mark = Mark(1 << 15);
    /// An attribute of any object gets a value, or somebody mentions `__init__`.
    pub const ATTR: Mark = Mark(1 << 16);
    /// Expressions that [`Writes`](crate::scan::Writes) has to know for more than calls in them: names as conditions
    /// or compared with none, `:=`, lambdas and generator expressions.
    pub const TESTS: Mark = Mark(1 << 17);

    pub fn has(self, any: Mark) -> bool {
        self.0 & any.0 != 0
    }
}

impl BitOr for Mark {
    type Output = Mark;
    fn bitor(self, other: Mark) -> Mark {
        Mark(self.0 | other.0)
    }
}

impl BitOrAssign for Mark {
    fn bitor_assign(&mut self, other: Mark) {
        self.0 |= other.0;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    /// In the code itself, the expressions of its lambdas included.
    pub own: Mark,
    /// In functions inside it, methods and lambdas with statements, and around these: default values, decorators and
    /// the fields of classes.
    pub inner: Mark,
}

impl Marks {
    pub fn of(b: &[Stmt]) -> Marks {
        let mut m = Marks::default();
        m.block(b);
        m
    }

    /// One of them occurs anywhere.
    pub fn has(self, any: Mark) -> bool {
        (self.own | self.inner).has(any)
    }

    fn block(&mut self, b: &[Stmt]) {
        for s in b {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Expr(e) => {
                if matches!(e.kind, ExprKind::Cond { .. } | ExprKind::ListComp { .. }) {
                    self.own |= Mark::EFFECT;
                }
                self.expr(e);
            }
            StmtKind::Decl { target, ty, value, .. } => {
                if ty.is_some() {
                    self.own |= Mark::TYPED;
                }
                self.target(target);
                self.exprs(value);
            }
            StmtKind::Assign { targets, value } => {
                targets.iter().for_each(|t| self.target(t));
                self.expr(value);
            }
            StmtKind::AugAssign { target, value, .. } => {
                self.target(target);
                self.expr(value);
            }
            StmtKind::If { branches, orelse } => {
                for (cond, b) in branches {
                    self.expr(cond);
                    self.block(b);
                }
                self.blocks(orelse);
            }
            StmtKind::While { cond, body, orelse } => {
                self.expr(cond);
                self.block(body);
                self.blocks(orelse);
            }
            StmtKind::For { target, iter, body, orelse } => {
                self.own |= Mark::BINDS;
                self.target(target);
                self.expr(iter);
                self.block(body);
                self.blocks(orelse);
            }
            StmtKind::Match { subject, arms } => {
                self.own |= Mark::BINDS;
                self.expr(subject);
                for a in arms {
                    let mut values = vec![];
                    a.patterns.iter().for_each(|p| crate::scan::pattern_values(p, &mut values));
                    values.into_iter().chain(&a.guard).for_each(|e| self.expr(e));
                    self.block(&a.body);
                }
            }
            StmtKind::Return(e) => {
                if e.is_some() {
                    self.own |= Mark::RESULT;
                }
                self.exprs(e);
            }
            StmtKind::Yield(e) => {
                self.own |= Mark::YIELD;
                self.exprs(e);
            }
            StmtKind::YieldFrom(e) => {
                self.own |= Mark::YIELD;
                self.expr(e);
            }
            StmtKind::Raise(e, cause) => {
                self.exprs(e);
                self.exprs(cause);
            }
            StmtKind::Try { body, handlers, orelse, finally } => {
                self.own |= Mark::TRY;
                self.block(body);
                handlers.iter().for_each(|h| self.block(&h.body));
                self.blocks(orelse);
                self.blocks(finally);
            }
            StmtKind::Del(e) => self.expr(e),
            StmtKind::Assert { cond, msg } => {
                self.expr(cond);
                self.exprs(msg);
            }
            StmtKind::Global(_) | StmtKind::Nonlocal(_) => self.own |= Mark::GLOBAL,
            StmtKind::Import(_) => self.own |= Mark::IMPORT,
            StmtKind::Func(f) => {
                self.own |= Mark::FUNC;
                self.func(f);
            }
            StmtKind::Class(c) => {
                self.own |= Mark::TYPE;
                if &*c.name.name == "self" {
                    self.inner |= Mark::ATTR_SET;
                }
                let values = c.fields.iter().filter_map(|f| f.default.as_ref()).chain(c.consts.iter().map(|c| &c.2));
                self.around(values.chain(c.options.iter().map(|o| &o.value)).chain(c.decorators.iter().map(|d| &d.expr)));
                let tuple = |b: &TypeExpr| matches!(&b.kind, TypeExprKind::Name { path, .. } if path.last().is_some_and(|n| &*n.name == "NamedTuple"));
                if c.bases().any(tuple) && c.fields.iter().filter_map(|f| f.default.as_ref()).any(|d| !is_literal(d)) {
                    self.inner |= Mark::DEFAULT;
                }
                c.methods.iter().for_each(|m| self.func(m));
            }
            StmtKind::Enum(e) => {
                self.own |= Mark::TYPE;
                e.methods.iter().for_each(|m| self.func(m));
            }
            StmtKind::Extend(e) => {
                self.own |= Mark::TYPE;
                e.methods.iter().for_each(|m| self.func(m));
            }
            StmtKind::Break | StmtKind::Continue | StmtKind::Pass => {}
            StmtKind::Extern(_) | StmtKind::TypeAlias { .. } | StmtKind::Alias { .. } => {}
        }
    }

    fn blocks(&mut self, b: &Option<Block>) {
        if let Some(b) = b {
            self.block(b);
        }
    }

    fn exprs(&mut self, e: &Option<Expr>) {
        if let Some(e) = e {
            self.expr(e);
        }
    }

    /// A function inside this code.
    fn func(&mut self, f: &FuncDef) {
        let m = f.body.marks();
        self.inner |= m.own | m.inner;
        let defaults = f.params.iter().filter_map(|p| p.default.as_ref());
        if defaults.clone().any(|d| !is_literal(d)) {
            self.inner |= Mark::DEFAULT;
        }
        // The `self` of a class method is a class.
        if f.cls.as_ref().is_some_and(|c| &*c.name == "self") {
            self.inner |= Mark::ATTR_SET;
        }
        self.around(defaults.chain(f.decorators.iter().map(|d| &d.expr)));
    }

    /// Expressions that belong to a function or class inside.
    fn around<'a>(&mut self, es: impl Iterator<Item = &'a Expr>) {
        for e in es {
            let mut m = Marks::default();
            m.expr(e);
            self.inner |= m.own | m.inner;
        }
    }

    fn target(&mut self, t: &Expr) {
        match &t.kind {
            ExprKind::Name(_) => {}
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| self.target(t)),
            ExprKind::Star(t) => self.target(t),
            ExprKind::Attr { obj, .. } if matches!(&obj.kind, ExprKind::Name(n) if &**n == "self") => self.own |= Mark::ATTR,
            _ => {
                if matches!(t.kind, ExprKind::Attr { .. }) {
                    self.own |= Mark::ATTR | Mark::ATTR_SET;
                }
                self.expr(t);
            }
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Call { callee, args } => match &callee.kind {
                ExprKind::Name(n) => match &**n {
                    "int" | "round" if args.len() == 1 => self.own |= Mark::TO_INT,
                    "dict" | "kamus" if args.iter().any(|a| a.name.is_some()) => self.own |= Mark::NAMED_ITEMS,
                    _ => {}
                },
                ExprKind::Attr { name, .. } if args.iter().any(|a| a.name.is_some()) && &*name.name == "update" => self.own |= Mark::NAMED_ITEMS,
                _ => {}
            },
            ExprKind::Attr { name, .. } if &*name.name == "__init__" => self.own |= Mark::ATTR,
            ExprKind::Walrus { .. } => self.own |= Mark::WALRUS | Mark::TESTS,
            ExprKind::Compare(a, rest) if matches!((&a.kind, &rest[..]), (ExprKind::Name(_), [(_, Expr { kind: ExprKind::None, .. })])) => self.own |= Mark::TESTS,
            ExprKind::Not(a) | ExprKind::Cond { cond: a, .. } if is_name(a) => self.own |= Mark::TESTS,
            ExprKind::And(a, b) | ExprKind::Or(a, b) if is_name(a) || is_name(b) => self.own |= Mark::TESTS,
            ExprKind::Lambda { body, .. } => {
                self.own |= Mark::LAMBDA | Mark::TESTS;
                if let LambdaBody::Block(b) = body {
                    let m = Marks::of(b);
                    self.inner |= m.own | m.inner;
                }
            }
            ExprKind::ListComp { clauses, .. } | ExprKind::SetComp { clauses, .. } | ExprKind::DictComp { clauses, .. } | ExprKind::GenExp { clauses, .. } => {
                if matches!(e.kind, ExprKind::GenExp { .. }) {
                    self.own |= Mark::TESTS;
                }
                for c in clauses {
                    if let CompClause::For { target, .. } = c {
                        self.target(target);
                    }
                }
            }
            _ => {}
        }
        children(e, |c| self.expr(c));
    }
}

fn is_name(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Name(_))
}

/// A value that is the same wherever it is evaluated: `1`, `-1.5`, `("a", none)`
pub fn is_literal(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None => true,
        ExprKind::Unary(_, x) => is_literal(x),
        ExprKind::Tuple(xs) => xs.iter().all(is_literal),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SourceMap;
    use crate::{parse_module, ParseOptions};
    use std::rc::Rc;

    fn parse(text: &str) -> Block {
        let mut map = SourceMap::new();
        let file = map.add("t.wr", format!("#lang en\n{text}\n"));
        let (m, diags) = parse_module(&map, file, &ParseOptions::default());
        assert!(diags.is_empty(), "{text}: {diags:?}");
        m.body
    }

    fn marks(text: &str) -> Marks {
        Marks::of(&parse(text))
    }

    #[test]
    fn each_mark_stands_for_its_code() {
        let all = [
            ("def f(): pass", Mark::FUNC),
            ("class A: pass", Mark::TYPE),
            ("x: int = 1", Mark::TYPED),
            ("for x in xs: pass", Mark::BINDS),
            ("match x:\n    case 1: pass", Mark::BINDS),
            ("try:\n    g()\nexcept:\n    pass", Mark::TRY),
            ("f(lambda x: x)", Mark::LAMBDA | Mark::TESTS),
            ("f(x for x in y)", Mark::TESTS),
            ("print(int(x) + 1)", Mark::TO_INT),
            ("d = dict(a=1)", Mark::NAMED_ITEMS),
            ("d.update(a=1)", Mark::NAMED_ITEMS),
            ("a.b = 1", Mark::ATTR | Mark::ATTR_SET),
            ("a, b.c = 1, 2", Mark::ATTR | Mark::ATTR_SET),
            ("self.b = 1", Mark::ATTR),
            ("a.__init__(1)", Mark::ATTR),
            ("print(a := f(1))", Mark::WALRUS | Mark::TESTS),
            ("x = a == none", Mark::TESTS),
            ("x = not a", Mark::TESTS),
            ("x = b() or a", Mark::TESTS),
            ("x = 1 if a else 2", Mark::TESTS),
            ("f(a == 1 and not b(), 2 if a() else 3)", Mark::default()),
            ("import math", Mark::IMPORT),
            ("f(x) if a() else none", Mark::EFFECT),
            ("[f(x) for x in xs]", Mark::EFFECT),
        ];
        for (text, mark) in all {
            assert_eq!(marks(text).own, mark, "{text}");
        }
        for text in ["x = a.b", "x = 1", "print(x, end=\"\")", "int(x, 2)", "d[a.b] = f(1)", "if a: b"] {
            assert_eq!(marks(text), Marks::default(), "{text}");
        }
    }

    #[test]
    fn inside_a_function() {
        let m = marks("def f(x, y=g(), z=-1):\n    global n\n    for i in x:\n        yield int(i)\n    return 1");
        assert_eq!(m.own, Mark::FUNC);
        assert_eq!(m.inner, Mark::GLOBAL | Mark::BINDS | Mark::YIELD | Mark::TO_INT | Mark::RESULT | Mark::DEFAULT);
        assert!(!marks("def f(x, y=1, z=(1, none)): pass").has(Mark::DEFAULT));
        assert!(marks("class A:\n    def m(self, x=[]): pass").inner.has(Mark::DEFAULT));
        assert!(marks("@d(lambda: 1)\ndef f(): pass").inner.has(Mark::LAMBDA));
        assert!(marks("class A:\n    f = lambda x: x").inner.has(Mark::LAMBDA));
    }

    #[test]
    fn a_change_is_noticed() {
        let mut b = parse("def f():\n    def g(): pass");
        let StmtKind::Func(f) = &mut b[0].kind else { panic!() };
        assert!(!f.body.marks().has(Mark::BINDS));
        let f = Rc::make_mut(f);
        let StmtKind::Func(g) = &mut f.body[0].kind else { panic!() };
        Rc::make_mut(g).body.extend(parse("for x in y: pass"));
        assert!(f.body.marks().inner.has(Mark::BINDS));
    }
}
