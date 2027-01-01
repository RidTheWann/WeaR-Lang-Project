//! What every name in a file stands for, by scope and not by its text: the first half of what the language server
//! knows. The second half, types and members, is in `members.rs`.
//!
//! The checker knows more, but only about programs without errors, and while somebody types there always are some.

use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// Where a name is declared.
#[derive(Clone, Debug)]
pub struct Decl<'a> {
    pub name: &'a str,
    /// Just the name.
    pub at: Span,
    /// The whole declaration.
    pub whole: Span,
    /// The part of the file where the name counts; a block for `var` and `let`.
    pub visible: Span,
    pub what: What<'a>,
}

#[derive(Clone, Debug)]
pub enum What<'a> {
    Func(&'a FuncDef),
    Extern(&'a ExternDef),
    Class(&'a ClassDef),
    Enum(&'a EnumDef),
    TypeAlias(&'a TypeExpr),
    /// `alias cetak = print`
    Alias(&'a str),
    /// `T` in `def first[T](...)`
    Generic,
    Param(&'a Param),
    /// `self`, and `cls` when the second value is true: the innermost class around it.
    Own(Owner<'a>, bool),
    Var { ty: Option<&'a TypeExpr>, init: Init<'a>, constant: bool },
    Field { ty: Option<&'a TypeExpr>, default: Option<&'a Expr> },
    Variant,
    /// `import a.b as c`: `c` stands for the whole path. In `import a.b` the name `a` stands for its first word.
    Module { path: &'a [Ident], shown: usize },
    /// `from path import name`
    From(&'a [Ident], &'a str),
}

#[derive(Clone, Copy, Debug)]
pub enum Owner<'a> {
    Class(&'a ClassDef),
    Enum(&'a EnumDef),
    Extend(&'a TypeExpr),
}

/// Where the value of a variable comes from.
#[derive(Clone, Debug)]
pub enum Init<'a> {
    Unknown,
    Value(&'a Expr),
    /// The target of a `for`.
    Element(&'a Expr),
    /// `except A as e`
    Caught(&'a TypeExpr),
    /// One of the names in `a, b = pair`
    Part(Rc<Init<'a>>, usize),
}

impl Init<'_> {
    fn is_loop(&self) -> bool {
        match self {
            Init::Element(_) => true,
            Init::Part(whole, _) => whole.is_loop(),
            _ => false,
        }
    }
}

/// The role of a name at one place.
#[derive(Clone, Debug)]
pub enum Use<'a> {
    Name(&'a str),
    /// `obj.name`
    Member(&'a Expr, &'a str),
    /// `callee(name=1)`
    Keyword(&'a Expr, &'a str),
    /// Part of a dotted name in a type or a pattern.
    Path(&'a [Ident], usize),
    /// Part of the path of an import.
    Import(&'a [Ident], usize),
    /// `from path import name`
    Imported(&'a [Ident], &'a str),
    /// The declaration itself.
    Here(Decl<'a>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScopeKind {
    Module,
    /// Methods do not see the names in the body of their class.
    Class,
    Function,
    Expression,
}

#[derive(Debug)]
struct Scope<'a> {
    span: Span,
    parent: usize,
    kind: ScopeKind,
    decls: Vec<Decl<'a>>,
    /// Names from `global a, b`
    globals: Vec<&'a str>,
    /// Names from `nonlocal a, b`
    outer: Vec<&'a str>,
}

/// The names of one file.
#[derive(Debug)]
pub struct Index<'a> {
    scopes: Vec<Scope<'a>>,
    uses: Vec<(Span, Use<'a>)>,
    /// Modules whose names all belong to this one: `from m import *` and `import "m.wr"`.
    pub stars: Vec<String>,
}

/// How an import is called in the tables of the server: `a.b`, or `"a.wr"` with the quotes.
pub fn import_key(import: &Import) -> String {
    match import {
        Import::Module { path, .. } | Import::From { path, .. } => dotted(path),
        Import::File { path, .. } => format!("\"{path}\""),
    }
}

pub fn dotted(path: &[Ident]) -> String {
    path.iter().map(|p| &*p.name).collect::<Vec<_>>().join(".")
}

/// The blocks inside a statement, without those of functions and classes.
pub fn blocks(s: &Stmt) -> Vec<&Block> {
    match &s.kind {
        StmtKind::If { branches, orelse } => branches.iter().map(|b| &b.1).chain(orelse).collect(),
        StmtKind::While { body, orelse, .. } | StmtKind::For { body, orelse, .. } => std::iter::once(body).chain(orelse).collect(),
        StmtKind::Match { arms, .. } => arms.iter().map(|a| &a.body).collect(),
        StmtKind::Try { body, handlers, orelse, finally } => {
            std::iter::once(body).chain(handlers.iter().map(|h| &h.body)).chain(orelse).chain(finally).collect()
        }
        _ => vec![],
    }
}

/// Every statement of a block and of the blocks inside it.
pub fn each_stmt<'a>(block: &'a Block, f: &mut dyn FnMut(&'a Stmt)) {
    for s in block {
        f(s);
        blocks(s).into_iter().for_each(|b| each_stmt(b, f));
    }
}

fn contains(span: Span, offset: usize) -> bool {
    (span.lo as usize..span.hi as usize).contains(&offset)
}

impl<'a> Index<'a> {
    pub fn new(module: &'a Module, text: &'a str) -> Index<'a> {
        let span = Span::new(module.file, 0, text.len() + 1);
        let mut w = Walker { index: Index { scopes: vec![], uses: vec![], stars: vec![] }, scope: 0, text, owner: None };
        w.inside(span, ScopeKind::Module, |w| w.block(&module.body));
        w.index
    }

    /// The declarations that `name` can mean at `offset`: several only for functions of the same name.
    pub fn resolve(&self, name: &str, offset: usize) -> Vec<Decl<'a>> {
        let mut at = self.scope_at(offset);
        let mut first = true;
        loop {
            let scope = &self.scopes[at];
            let found = scope.find(name, offset, first);
            if !found.is_empty() || at == 0 {
                return found;
            }
            first = false;
            at = if scope.globals.contains(&name) { 0 } else { scope.parent };
        }
    }

    /// All names that count at `offset`, the innermost first.
    pub fn visible(&self, offset: usize) -> Vec<Decl<'a>> {
        let mut out: Vec<Decl> = vec![];
        let mut at = self.scope_at(offset);
        let mut first = true;
        loop {
            let scope = &self.scopes[at];
            let seen = |d: &&Decl| (first || scope.shows_inside(d)) && (contains(d.visible, offset) || at == 0);
            let found: Vec<Decl> = scope.decls.iter().filter(seen).cloned().collect();
            out.extend(found);
            if at == 0 {
                return out;
            }
            first = false;
            at = scope.parent;
        }
    }

    /// Names at the top level of the file.
    pub fn top(&self) -> &[Decl<'a>] {
        &self.scopes[0].decls
    }

    pub fn use_at(&self, offset: usize) -> Option<(Span, Use<'a>)> {
        // A cursor behind the last letter belongs to the name too.
        let touches = |(span, _): &&(Span, Use)| span.lo as usize <= offset && offset <= span.hi as usize;
        let inside = |(span, _): &&(Span, Use)| contains(*span, offset);
        self.uses.iter().find(inside).or_else(|| self.uses.iter().find(touches)).cloned()
    }

    fn scope_at(&self, offset: usize) -> usize {
        self.scopes.iter().rposition(|s| contains(s.span, offset)).unwrap_or(0)
    }
}

impl<'a> Scope<'a> {
    fn find(&self, name: &str, offset: usize, first: bool) -> Vec<Decl<'a>> {
        let mut found: Vec<&Decl> = self.decls.iter().filter(|d| d.name == name && (first || self.shows_inside(d))).collect();
        if found.iter().all(|d| matches!(d.what, What::Func(_) | What::Extern(_))) {
            return found.into_iter().cloned().collect();
        }
        if self.kind != ScopeKind::Module || found.iter().any(|d| contains(d.visible, offset)) {
            found.retain(|d| contains(d.visible, offset));
        }
        // The smallest block wins, and in it the last declaration before the place: `var` can declare a name again.
        let before = |d: &&Decl| d.at.lo as usize <= offset;
        let size = |d: &&Decl| d.visible.hi - d.visible.lo;
        let Some(least) = found.iter().map(|d| size(d)).min() else { return vec![] };
        found.retain(|d| size(d) == least);
        found.iter().rev().find(|d| before(d)).or(found.first()).map(|d| (*d).clone()).into_iter().collect()
    }

    /// Whether the functions and classes inside this scope see the name.
    fn shows_inside(&self, d: &Decl) -> bool {
        self.kind != ScopeKind::Class || matches!(d.what, What::Generic)
    }
}

struct Walker<'a> {
    index: Index<'a>,
    scope: usize,
    text: &'a str,
    owner: Option<Owner<'a>>,
}

impl<'a> Walker<'a> {
    fn inside(&mut self, span: Span, kind: ScopeKind, f: impl FnOnce(&mut Self)) {
        let parent = self.scope;
        self.scope = self.index.scopes.len();
        self.index.scopes.push(Scope { span, parent, kind, decls: vec![], globals: vec![], outer: vec![] });
        f(self);
        self.scope = parent;
    }

    fn declare(&mut self, name: &'a str, at: Span, whole: Span, what: What<'a>) {
        let visible = self.index.scopes[self.scope].span;
        self.declare_in(name, at, whole, visible, what);
    }

    fn declare_in(&mut self, name: &'a str, at: Span, whole: Span, visible: Span, what: What<'a>) {
        let decl = Decl { name, at, whole, visible, what };
        self.index.scopes[self.scope].decls.push(decl.clone());
        self.record(name, at, Use::Here(decl));
    }

    /// The parser adds names of its own, for `with` for example; they have the place of something else.
    fn record(&mut self, name: &str, at: Span, role: Use<'a>) {
        let written = self.text.get(at.lo as usize..at.hi as usize).unwrap_or("");
        let is_word = !written.is_empty() && written.chars().all(|c| c == '_' || c.is_alphanumeric());
        if is_word && (written == name || !name.starts_with("__")) {
            self.index.uses.push((at, role));
        }
    }

    fn block(&mut self, block: &'a Block) {
        let visible = block.first().zip(block.last()).map(|(a, b)| a.span.to(b.span));
        block.iter().for_each(|s| self.stmt(s, visible));
    }

    fn stmt(&mut self, s: &'a Stmt, block: Option<Span>) {
        use StmtKind::*;
        match &s.kind {
            Expr(e) | YieldFrom(e) | Del(e) => self.expr(e),
            Decl { kind, target, ty, value } => {
                ty.iter().for_each(|t| self.ty(t));
                value.iter().for_each(|v| self.expr(v));
                let init = value.as_ref().map_or(Init::Unknown, Init::Value);
                let visible = block.filter(|_| *kind != DeclKind::Bare);
                self.target(target, ty.as_ref(), init, s.span, visible, *kind == DeclKind::Const);
            }
            Assign { targets, value } => {
                self.expr(value);
                targets.iter().for_each(|t| self.target(t, None, Init::Value(value), s.span, None, false));
            }
            AugAssign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            If { branches, .. } => branches.iter().for_each(|b| self.expr(&b.0)),
            While { cond, .. } => self.expr(cond),
            For { target, iter, .. } => {
                self.expr(iter);
                self.target(target, None, Init::Element(iter), target.span, None, false);
            }
            Match { subject, arms } => {
                self.expr(subject);
                for arm in arms {
                    arm.patterns.iter().for_each(|p| self.pattern(p, Init::Value(subject)));
                    arm.guard.iter().for_each(|g| self.expr(g));
                }
            }
            Return(e) | Yield(e) => e.iter().for_each(|e| self.expr(e)),
            Raise(a, b) => a.iter().chain(b).for_each(|e| self.expr(e)),
            Try { handlers, .. } => {
                for h in handlers {
                    h.types.iter().for_each(|t| self.ty(t));
                    if let Some(n) = &h.name {
                        let init = h.types.first().map_or(Init::Unknown, Init::Caught);
                        self.variable(&n.name, n.span, h.span, None, None, init, false);
                    }
                }
            }
            Assert { cond, msg } => std::iter::once(cond).chain(msg).for_each(|e| self.expr(e)),
            Global(names) => {
                for n in names {
                    self.index.scopes[self.scope].globals.push(&n.name);
                    self.record(&n.name, n.span, Use::Name(&n.name));
                }
            }
            Nonlocal(names) => {
                for n in names {
                    self.index.scopes[self.scope].outer.push(&n.name);
                    self.record(&n.name, n.span, Use::Name(&n.name));
                }
            }
            Import(import) => self.import(import, s.span),
            Func(f) => {
                self.declare(&f.name.name, f.name.span, s.span, What::Func(f));
                self.func(f, s.span, None);
            }
            Class(c) => {
                self.declare(&c.name.name, c.name.span, s.span, What::Class(c));
                self.class(c, s.span);
            }
            Enum(e) => {
                self.declare(&e.name.name, e.name.span, s.span, What::Enum(e));
                self.enumeration(e, s.span);
            }
            Extern(e) => {
                self.declare(&e.name.name, e.name.span, s.span, What::Extern(e));
                self.inside(s.span, ScopeKind::Function, |w| w.params(&e.params, &e.ret));
            }
            Extend(e) => {
                self.ty(&e.ty);
                let owner = self.owner.replace(Owner::Extend(&e.ty));
                e.methods.iter().for_each(|m| self.func(m, m.span, self.owner));
                self.owner = owner;
            }
            TypeAlias { name, ty, .. } => {
                self.declare(&name.name, name.span, s.span, What::TypeAlias(ty));
                self.ty(ty);
            }
            Alias { name, target } => self.declare(&name.name, name.span, s.span, What::Alias(&target.name)),
            Break | Continue | Pass => {}
        }
        blocks(s).into_iter().for_each(|b| self.block(b));
    }

    fn import(&mut self, import: &'a Import, whole: Span) {
        match import {
            Import::Module { path, alias } => {
                for (i, part) in path.iter().enumerate() {
                    self.record(&part.name, part.span, Use::Import(path, i));
                }
                if let Some(name) = alias.as_ref().or(path.first()) {
                    let shown = if alias.is_some() { path.len() } else { 1 };
                    self.declare(&name.name, name.span, whole, What::Module { path, shown });
                }
            }
            Import::From { path, names } => {
                for (i, part) in path.iter().enumerate() {
                    self.record(&part.name, part.span, Use::Import(path, i));
                }
                if names.is_empty() {
                    self.index.stars.push(import_key(import));
                }
                for (name, alias) in names {
                    self.record(&name.name, name.span, Use::Imported(path, &name.name));
                    let own = alias.as_ref().unwrap_or(name);
                    self.declare(&own.name, own.span, whole, What::From(path, &name.name));
                }
            }
            Import::File { .. } => self.index.stars.push(import_key(import)),
        }
    }

    fn func(&mut self, f: &'a FuncDef, whole: Span, owner: Option<Owner<'a>>) {
        if owner.is_some() {
            self.record(&f.name.name, f.name.span, Use::Here(method(f)));
        }
        f.decorators.iter().for_each(|d| self.expr(&d.expr));
        self.inside(whole, ScopeKind::Function, |w| {
            f.generics.iter().for_each(|g| w.declare(&g.name, g.span, g.span, What::Generic));
            if let (Some(cls), Some(owner)) = (&f.cls, owner) {
                w.declare(&cls.name, cls.span, cls.span, What::Own(owner, true));
            }
            let mut params = &f.params[..];
            if let (Some(owner), Some((own, rest))) = (owner, params.split_first()) {
                if own.ty.is_none() && &*own.name.name == "self" {
                    w.declare(&own.name.name, own.name.span, own.name.span, What::Own(owner, false));
                    params = rest;
                }
            }
            w.params(params, &f.ret);
            w.block(&f.body);
        });
    }

    fn params(&mut self, params: &'a [Param], ret: &'a Option<TypeExpr>) {
        for p in params {
            p.ty.iter().for_each(|t| self.ty(t));
            p.default.iter().for_each(|d| self.expr(d));
            let mut whole = p.name.span;
            for span in p.ty.iter().map(|t| t.span).chain(p.default.iter().map(|d| d.span)) {
                // The default of `**options` is made up.
                whole = if p.rest && span.lo < whole.lo { whole } else { whole.to(span) };
            }
            self.declare(&p.name.name, p.name.span, whole, What::Param(p));
        }
        ret.iter().for_each(|t| self.ty(t));
    }

    fn class(&mut self, c: &'a ClassDef, whole: Span) {
        c.bases().for_each(|t| self.ty(t));
        c.decorators.iter().for_each(|d| self.expr(&d.expr));
        let owner = self.owner.replace(Owner::Class(c));
        self.inside(whole, ScopeKind::Class, |w| {
            c.generics.iter().for_each(|g| w.declare(&g.name, g.span, g.span, What::Generic));
            for f in &c.fields {
                f.ty.iter().for_each(|t| w.ty(t));
                f.default.iter().for_each(|d| w.expr(d));
            }
            for (_, ty, value) in &c.consts {
                ty.iter().for_each(|t| w.ty(t));
                w.expr(value);
            }
            for d in own_values(c) {
                w.index.scopes[w.scope].decls.push(d.clone());
                w.record(d.name, d.at, Use::Here(d));
            }
            c.methods.iter().for_each(|m| w.func(m, m.span, w.owner));
        });
        self.owner = owner;
    }

    fn enumeration(&mut self, e: &'a EnumDef, whole: Span) {
        let owner = self.owner.replace(Owner::Enum(e));
        self.inside(whole, ScopeKind::Class, |w| {
            e.generics.iter().for_each(|g| w.declare(&g.name, g.span, g.span, What::Generic));
            for v in &e.variants {
                v.fields.iter().for_each(|f| w.ty(&f.1));
                w.record(&v.name.name, v.name.span, Use::Here(variant(v)));
            }
            e.methods.iter().for_each(|m| w.func(m, m.span, w.owner));
        });
        self.owner = owner;
    }

    /// Names that an assignment declares; other targets only use names.
    fn target(&mut self, e: &'a Expr, ty: Option<&'a TypeExpr>, init: Init<'a>, whole: Span, visible: Option<Span>, constant: bool) {
        match &e.kind {
            ExprKind::Name(n) => {
                let whole = if init.is_loop() { e.span } else { whole };
                self.variable(n, e.span, whole, visible, ty, init, constant);
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                let init = Rc::new(init);
                for (i, item) in items.iter().enumerate() {
                    self.target(item, None, Init::Part(init.clone(), i), whole, visible, constant);
                }
            }
            ExprKind::Star(rest) => self.target(rest, None, Init::Unknown, whole, visible, constant),
            _ => self.expr(e),
        }
    }

    /// Only the first assignment declares a variable. `visible` is the block of a `var`.
    #[allow(clippy::too_many_arguments)]
    fn variable(&mut self, name: &'a str, at: Span, whole: Span, visible: Option<Span>, ty: Option<&'a TypeExpr>, init: Init<'a>, constant: bool) {
        let scope = &self.index.scopes[self.scope];
        let known = scope.globals.contains(&name) || scope.outer.contains(&name) || !scope.find(name, at.lo as usize, true).is_empty();
        if known && visible.is_none() && ty.is_none() {
            return self.record(name, at, Use::Name(name));
        }
        let visible = visible.unwrap_or(scope.span);
        self.declare_in(name, at, whole, visible, What::Var { ty, init, constant });
    }

    fn pattern(&mut self, p: &'a Pattern, init: Init<'a>) {
        let unknown = || Init::Unknown;
        match &p.kind {
            PatternKind::Name(n) if n.name.starts_with(char::is_uppercase) => self.record(&n.name, n.span, Use::Name(&n.name)),
            PatternKind::Name(n) => self.variable(&n.name, n.span, p.span, None, None, init, false),
            PatternKind::As(inner, n) => {
                self.variable(&n.name, n.span, p.span, None, None, init.clone(), false);
                self.pattern(inner, init);
            }
            PatternKind::Rest(Some(n)) => self.variable(&n.name, n.span, p.span, None, None, unknown(), false),
            PatternKind::Variant { path, args, .. } => {
                for (i, part) in path.iter().enumerate() {
                    self.record(&part.name, part.span, Use::Path(path, i));
                }
                args.iter().flatten().for_each(|a| self.pattern(a, unknown()));
            }
            PatternKind::Tuple(items) => {
                let init = Rc::new(init);
                items.iter().enumerate().for_each(|(i, a)| self.pattern(a, Init::Part(init.clone(), i)));
            }
            PatternKind::List(items) => items.iter().for_each(|a| self.pattern(a, unknown())),
            PatternKind::Or(items) => items.iter().for_each(|a| self.pattern(a, init.clone())),
            PatternKind::Field(_, inner) => self.pattern(inner, unknown()),
            PatternKind::Dict(entries) => entries.iter().for_each(|(_, a)| self.pattern(a, unknown())),
            PatternKind::Wildcard | PatternKind::Literal(_) | PatternKind::Rest(None) => {}
        }
    }

    fn ty(&mut self, t: &'a TypeExpr) {
        match &t.kind {
            TypeExprKind::Name { path, args } => {
                for (i, part) in path.iter().enumerate() {
                    self.record(&part.name, part.span, Use::Path(path, i));
                }
                args.iter().for_each(|a| self.ty(a));
            }
            TypeExprKind::Optional(t) | TypeExprKind::Weak(t) => self.ty(t),
            TypeExprKind::Func { params, ret } => params.iter().chain(ret.as_deref()).for_each(|t| self.ty(t)),
            TypeExprKind::Tuple(items) => items.iter().for_each(|t| self.ty(t)),
        }
    }

    fn expr(&mut self, e: &'a Expr) {
        use ExprKind::*;
        match &e.kind {
            Int(_) | Float(_) | Str(_) | Bool(_) | None => {}
            Name(n) => self.record(n, e.span, Use::Name(n)),
            FString(parts) => parts.iter().for_each(|p| match p {
                FPart::Lit(_) => {}
                FPart::Expr { expr, .. } => self.expr(expr),
                FPart::Computed { expr, spec } => {
                    self.expr(expr);
                    self.expr(spec);
                }
            }),
            List(items) | Tuple(items) | Set(items) => items.iter().for_each(|x| self.expr(x)),
            Dict(entries) => entries.iter().for_each(|(k, v)| k.iter().chain([v]).for_each(|x| self.expr(x))),
            Star(a) | Unary(_, a) | Not(a) | Unwrap(a) | Await(a) | AsyncIter(a) => self.expr(a),
            Walrus { name, value } => {
                self.expr(value);
                self.variable(&name.name, name.span, e.span, Option::None, Option::None, Init::Value(value), false);
            }
            ListComp { elt, clauses } | SetComp { elt, clauses } | GenExp { elt, clauses } => self.comprehension(e.span, clauses, &[elt]),
            DictComp { key, value, clauses } => self.comprehension(e.span, clauses, &[key, value]),
            Binary(_, a, b) | And(a, b) | Or(a, b) | Coalesce(a, b) | Index { obj: a, index: b } => {
                self.expr(a);
                self.expr(b);
            }
            Compare(first, rest) => std::iter::once(&**first).chain(rest.iter().map(|r| &r.1)).for_each(|x| self.expr(x)),
            Cond { cond, then, other } => [cond, then, other].into_iter().for_each(|x| self.expr(x)),
            Call { callee, args } => {
                self.expr(callee);
                for a in args {
                    if let Some(n) = &a.name {
                        self.record(&n.name, n.span, Use::Keyword(callee, &n.name));
                    }
                    self.expr(&a.value);
                }
            }
            Attr { obj, name, .. } => {
                self.expr(obj);
                self.record(&name.name, name.span, Use::Member(obj, &name.name));
            }
            Slice { obj, lo, hi, step } => {
                self.expr(obj);
                [lo, hi, step].into_iter().flatten().for_each(|x| self.expr(x));
            }
            Lambda { params, body } => self.inside(e.span, ScopeKind::Function, |w| {
                w.params(params, &Option::None);
                match body {
                    LambdaBody::Expr(x) => w.expr(x),
                    LambdaBody::Block(b) => w.block(b),
                }
            }),
        }
    }

    fn comprehension(&mut self, span: Span, clauses: &'a [CompClause], results: &[&'a Expr]) {
        self.inside(span, ScopeKind::Expression, |w| {
            for c in clauses {
                match c {
                    CompClause::For { target, iter } => {
                        w.expr(iter);
                        w.target(target, None, Init::Element(iter), target.span, None, false);
                    }
                    CompClause::If(cond) => w.expr(cond),
                }
            }
            results.iter().for_each(|x| w.expr(x));
        });
    }
}

fn decl<'a>(name: &'a Ident, whole: Span, visible: Span, what: What<'a>) -> Decl<'a> {
    Decl { name: &name.name, at: name.span, whole, visible, what }
}

/// The fields of a class: declared ones, constants, and the ones that its methods assign first.
pub fn own_values(c: &ClassDef) -> Vec<Decl<'_>> {
    let mut out: Vec<Decl> = vec![];
    for f in &c.fields {
        let parts = f.ty.iter().map(|t| t.span).chain(f.default.iter().map(|d| d.span));
        let what = What::Field { ty: f.ty.as_ref(), default: f.default.as_ref() };
        out.push(decl(&f.name, parts.fold(f.name.span, Span::to), c.span, what));
    }
    for (name, ty, value) in &c.consts {
        let what = What::Var { ty: ty.as_ref(), init: Init::Value(value), constant: true };
        out.push(decl(name, name.span.to(value.span), c.span, what));
    }
    for m in &c.methods {
        each_stmt(&m.body, &mut |s| {
            let (targets, ty, value) = match &s.kind {
                StmtKind::Assign { targets, value } => (&targets[..], None, Some(value)),
                StmtKind::Decl { target, ty, value, .. } => (std::slice::from_ref(target), ty.as_ref(), value.as_ref()),
                _ => return,
            };
            for t in targets {
                let ExprKind::Attr { obj, name, .. } = &t.kind else { continue };
                let own = matches!(&obj.kind, ExprKind::Name(n) if &**n == "self");
                if own && !out.iter().any(|d| d.name == &*name.name) {
                    out.push(decl(name, s.span, c.span, What::Field { ty, default: value }));
                }
            }
        });
    }
    out
}

pub fn variant(v: &VariantDef) -> Decl<'_> {
    let whole = v.fields.iter().fold(v.name.span, |all, f| all.to(f.1.span));
    decl(&v.name, whole, whole, What::Variant)
}

pub fn method(f: &FuncDef) -> Decl<'_> {
    decl(&f.name, f.span, f.span, What::Func(f))
}
