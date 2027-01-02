//! `class Shape: pass` with subclasses that all have `area()` and `name`: `shape.area()` and
//! `shape.name` work, as if `Shape` had an abstract method for each. Nothing is made of these
//! methods unless a program uses them; those with a name that starts with `GET` read a field.
//!
//! A class without `__eq__` whose subclasses have one gets `return self is other`, so that the
//! operator looks at the class the object really has; `__hash__` works the same way. When a subclass
//! has a `__bool__` or `__len__`, the objects of the class itself count as true.

use crate::decls::*;
use crate::modules::{Loaded, ModId};
use crate::scan::{self, Name};
use crate::ty::DeclId;
use wear_syntax::map::HashMap;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

pub const GET: &str = "get ";

/// Special methods that an operator, a loop or `with` calls. The others have a meaning for every object.
const OPERATORS: &[&str] = &[
    "__len__", "__iter__", "__next__", "__contains__", "__getitem__", "__setitem__", "__delitem__", "__call__", "__enter__", "__exit__",
    "__lt__", "__le__", "__gt__", "__ge__", "__add__", "__sub__", "__mul__", "__div__", "__floordiv__", "__mod__", "__pow__", "__matmul__",
    "__and__", "__or__", "__xor__", "__lshift__", "__rshift__", "__neg__", "__pos__", "__invert__", "__abs__", "__radd__", "__rsub__", "__rmul__",
    "__rdiv__", "__iadd__", "__isub__", "__imul__", "__idiv__", "__iand__", "__ior__", "__ixor__", "__int__", "__float__", "__index__",
];

/// `__setattr__ size`, see `attr_hooks.rs`
fn is_set(n: &str) -> bool {
    n.strip_prefix(crate::attr_hooks::SET).is_some_and(|n| n.starts_with(' ') && !n.contains('@'))
}

/// What a class has under some name.
#[derive(Clone, Copy)]
enum Member<'a> {
    Field,
    Method(ModId, &'a FuncDef),
    /// `@property`
    Getter(ModId, &'a FuncDef),
}

pub fn find(d: &Decls, l: &Loaded) -> Vec<(DeclId, FuncDef)> {
    let mut out = vec![];
    let mut done = HashMap::default();
    for i in 0..d.types.len() as u32 {
        if d.types[i as usize].link.is_none() {
            implied(d, l, DeclId(i), &mut done, &mut out);
            equality(d, l, DeclId(i), &mut out);
            truth(d, l, DeclId(i), &mut out);
            format(d, l, DeclId(i), &mut out);
        }
    }
    out
}

fn equality(d: &Decls, l: &Loaded, c: DeclId, out: &mut Vec<(DeclId, FuncDef)>) {
    let t = d.ty(c);
    let plain = |t: &TypeDecl| t.generics.is_empty() && t.kind == TypeKind::Class;
    let eq = |t: &TypeDecl| t.methods.get("__eq__").map(|fs| d.func(fs[0]).def);
    // The class `Lit | Name`, see `unite.rs`, has only an `__eq__`.
    let made = eq(t).is_some() && t.name.contains(" | ") && !t.methods.contains_key("__hash__");
    if t.base.is_some() || !plain(t) || eq(t).is_some() && !made || l.mods[t.module.0 as usize].is_std {
        return;
    }
    // One that takes only objects of its own class cannot be asked about others.
    let narrow = |t: &TypeDecl| {
        eq(t).is_some_and(|f| !plain(t) || (f.span != f.name.span && f.params.get(1).is_none_or(|p| p.ty.is_some())))
    };
    if !made && (d.subclass_with(c, |t| eq(t).is_some()).is_none() || d.subclass_with(c, narrow).is_some()) {
        return;
    }
    let ident = |n: &str| Ident { name: n.into(), span: t.span };
    let name = |n: &str| expr(ExprKind::Name(n.into()), t.span);
    let ty = |n: &str| Some(TypeExpr { kind: TypeExprKind::Name { path: vec![ident(n)], args: vec![] }, span: t.span });
    let mut add = |n: &str, ret: &str, more: Vec<Param>, value: ExprKind| {
        let mut def = getter("", t.span, StmtKind::Return(Some(expr(value, t.span))));
        def.name = ident(n);
        def.params.extend(more);
        def.ret = ty(ret);
        out.push((c, def));
    };
    let other = Param { name: ident("other"), ty: ty(&t.name), default: None, star: false, named: false, rest: false };
    if !made {
        add("__eq__", "bool", vec![other], ExprKind::Compare(name("self").into(), vec![(CmpOp::Is, name("other"))]));
    }
    if d.subclass_with(c, |t| t.methods.contains_key("__hash__")).is_some() {
        let me = vec![Arg { name: None, value: name("self") }];
        add("__hash__", "int", vec![], ExprKind::Call { callee: name("__hash_ref").into(), args: me });
    }
}

fn truth(d: &Decls, l: &Loaded, c: DeclId, out: &mut Vec<(DeclId, FuncDef)>) {
    let t = d.ty(c);
    let plain = |t: &TypeDecl| t.generics.is_empty() && t.kind == TypeKind::Class;
    let has = |c: DeclId, n: &str| d.find_method(c, n).is_some();
    if t.base.is_some() || !plain(t) || l.mods[t.module.0 as usize].is_std || has(c, "__bool__") || has(c, "__len__") {
        return;
    }
    let answers = |t: &TypeDecl| t.methods.contains_key("__bool__") || t.methods.contains_key("__len__");
    if d.subclass_with(c, answers).is_none() || d.subclass_with(c, |t| answers(t) && !plain(t)).is_some() {
        return;
    }
    let mut add = |c: DeclId, value: ExprKind| {
        let span = d.ty(c).span;
        let mut def = getter("", span, StmtKind::Return(Some(expr(value, span))));
        def.name = Ident { name: "__bool__".into(), span };
        def.ret = Some(TypeExpr { kind: TypeExprKind::Name { path: vec![Ident { name: "bool".into(), span }], args: vec![] }, span });
        out.push((c, def));
    };
    add(c, ExprKind::Bool(true));
    let mut todo = t.children.clone();
    while let Some(k) = todo.pop() {
        let t = d.ty(k);
        if t.methods.contains_key("__len__") && !has(k, "__bool__") {
            let name = |n: &str| expr(ExprKind::Name(n.into()), t.span);
            let len = ExprKind::Call { callee: name("len").into(), args: vec![Arg { name: None, value: name("self") }] };
            add(k, ExprKind::Compare(expr(len, t.span).into(), vec![(CmpOp::Ne, expr(ExprKind::Int(0), t.span))]));
        }
        todo.extend(&t.children);
    }
}

/// `f"{shape:>8}"` asks the class the object really has, so a class without `__format__` whose subclasses have one
/// gets the format of any other object.
fn format(d: &Decls, l: &Loaded, c: DeclId, out: &mut Vec<(DeclId, FuncDef)>) {
    let t = d.ty(c);
    let plain = |t: &TypeDecl| t.generics.is_empty() && t.kind == TypeKind::Class;
    let has = |t: &TypeDecl| t.methods.contains_key("__format__");
    if t.base.is_some() || !plain(t) || l.mods[t.module.0 as usize].is_std || has(t) {
        return;
    }
    if d.subclass_with(c, has).is_none() || d.subclass_with(c, |t| has(t) && !plain(t)).is_some() {
        return;
    }
    let ident = |n: &str| Ident { name: n.into(), span: t.span };
    let name = |n: &str| expr(ExprKind::Name(n.into()), t.span);
    let ty = |n: &str| Some(TypeExpr { kind: TypeExprKind::Name { path: vec![ident(n)], args: vec![] }, span: t.span });
    let text = ExprKind::Call { callee: name("str").into(), args: vec![Arg { name: None, value: name("self") }] };
    let args = [expr(text, t.span), name("spec")].map(|value| Arg { name: None, value }).into();
    let value = ExprKind::Call { callee: name("__format_plain").into(), args };
    let mut def = getter("", t.span, StmtKind::Return(Some(expr(value, t.span))));
    def.name = ident("__format__");
    def.params.push(Param { name: ident("spec"), ty: ty("str"), default: None, star: false, named: false, rest: false });
    def.ret = ty("str");
    out.push((c, def));
}

/// Members of `c` itself and those that all its subclasses have.
fn implied<'a>(
    d: &Decls<'a>,
    l: &Loaded,
    c: DeclId,
    done: &mut HashMap<u32, HashMap<Name, Member<'a>>>,
    out: &mut Vec<(DeclId, FuncDef)>,
) -> HashMap<Name, Member<'a>> {
    if let Some(m) = done.get(&c.0) {
        return m.clone();
    }
    let t = d.ty(c);
    let mut own = HashMap::default();
    if t.kind != TypeKind::Class || !t.generics.is_empty() {
        return own;
    }
    // What a class gets from its second base class is new to the first one.
    let line = if t.direct.len() > 1 { &t.line[..] } else { &[c] };
    for t in line.iter().rev().map(|c| d.ty(*c)) {
        for f in &t.fields {
            own.insert(f.name.clone(), Member::Field);
        }
        for (n, fs) in &t.methods {
            let f = d.func(fs[0]);
            if fs.len() == 1 && !f.is_static && f.def.generics.is_empty() && (!n.starts_with("__") || OPERATORS.contains(&&**n) || is_set(n)) && !f.marks.setter {
                let member = if f.marks.getter { Member::Getter } else { Member::Method };
                own.insert(n.clone(), member(f.module, f.def));
            }
        }
    }
    let children = d.real_children(c);
    let below: Vec<_> = children.iter().map(|k| implied(d, l, *k, done, out)).collect();
    if let (Some((first, rest)), false) = (below.split_first(), l.mods[t.module.0 as usize].is_std) {
        let mut names: Vec<&Name> = first.keys().filter(|n| rest.iter().all(|k| k.contains_key(*n))).collect();
        names.sort();
        for n in names {
            if d.has_field(c, n) || d.find_method(c, n).is_some() {
                continue;
            }
            let all: Vec<Member> = below.iter().map(|k| k[n]).collect();
            let Some(def) = common(n, t, &all) else { continue };
            if let Member::Field = all[0] {
                // The subclasses that declare the field read it.
                for k in children.iter().filter(|k| d.has_field(**k, n)) {
                    let me = expr(ExprKind::Name("self".into()), d.ty(*k).span);
                    let name = Ident { name: n.clone(), span: d.ty(*k).span };
                    let get = expr(ExprKind::Attr { obj: me.into(), name, optional: false }, d.ty(*k).span);
                    out.push((*k, getter(n, d.ty(*k).span, StmtKind::Return(Some(get)))));
                }
            }
            out.push((c, def));
            own.insert(n.clone(), all[0]);
        }
    }
    done.insert(c.0, own.clone());
    own
}

fn expr(kind: ExprKind, span: Span) -> Expr {
    Expr { kind, span }
}

fn getter(name: &str, span: Span, body: StmtKind) -> FuncDef {
    FuncDef {
        name: Ident { name: format!("{GET}{name}").into(), span },
        generics: vec![],
        params: vec![Param { name: Ident { name: "self".into(), span }, ty: None, default: None, star: false, named: false, rest: false }],
        ret: None,
        body: vec![Stmt { kind: body, span }].into(),
        export: false,
        is_async: false,
        decorators: vec![],
        cls: None,
        doc: None,
        span,
    }
}

/// The abstract method that stands for all of these.
fn common(name: &Name, class: &TypeDecl, all: &[Member]) -> Option<FuncDef> {
    let span = class.span;
    let message = expr(ExprKind::Str(format!("`{}` has no `{name}`", class.name).into()), span);
    let error = expr(ExprKind::Name("NotImplementedError".into()), span);
    let error = ExprKind::Call { callee: error.into(), args: vec![Arg { name: None, value: message }] };
    let body = StmtKind::Raise(Some(expr(error, span)), None);
    let mut defs = vec![];
    for m in all {
        match m {
            Member::Field if all.iter().all(|m| matches!(m, Member::Field)) => return Some(getter(name, span, body)),
            Member::Field => return None,
            Member::Method(m, f) if !matches!(all[0], Member::Getter(..)) => defs.push((*m, *f)),
            Member::Getter(m, f) if matches!(all[0], Member::Getter(..)) => defs.push((*m, *f)),
            _ => return None,
        }
    }
    let first = defs[0].1;
    if defs.iter().any(|f| f.1.params.len() != first.params.len()) {
        return None;
    }
    // A type or a default that all of them have belongs to the common method, too.
    let same = |of: &dyn Fn(&FuncDef) -> Option<&TypeExpr>| {
        let shown = |f: &(ModId, &FuncDef)| of(f.1).filter(|_| f.0 == class.module).map(crate::check::show_te);
        let a = shown(&defs[0])?;
        defs.iter().all(|f| shown(f).as_ref() == Some(&a)).then(|| of(first).cloned()).flatten()
    };
    let mut params = vec![];
    for (i, p) in first.params.iter().enumerate() {
        let default = p.default.clone();
        if defs.iter().any(|f| !same_literal(&f.1.params[i].default, &default)) {
            return None;
        }
        let differs = |q: &Param| q.star != p.star || q.named != p.named || (p.named && q.name.name != p.name.name);
        if defs.iter().any(|f| differs(&f.1.params[i])) {
            return None;
        }
        params.push(Param { name: p.name.clone(), ty: same(&|f| f.params[i].ty.as_ref()), default, star: p.star, named: p.named, rest: p.rest });
    }
    let mut def = getter(name, span, body);
    def.name.name = name.clone();
    if let Member::Getter(..) = all[0] {
        def.decorators = first.decorators.clone();
    }
    def.params = params;
    def.ret = same(&|f| f.ret.as_ref());
    // Without a result nothing may be returned anywhere.
    if def.ret.is_none() && defs.iter().any(|f| scan::returns_value(&f.1.body) != scan::returns_value(&first.body)) {
        return None;
    }
    Some(def)
}

fn same_literal(a: &Option<Expr>, b: &Option<Expr>) -> bool {
    match (a.as_ref().map(|e| &e.kind), b.as_ref().map(|e| &e.kind)) {
        (None, None) | (Some(ExprKind::None), Some(ExprKind::None)) => true,
        (Some(ExprKind::Int(a)), Some(ExprKind::Int(b))) => a == b,
        (Some(ExprKind::Str(a)), Some(ExprKind::Str(b))) => a == b,
        (Some(ExprKind::Bool(a)), Some(ExprKind::Bool(b))) => a == b,
        _ => false,
    }
}

/// Registers what `find` has found.
pub fn declare<'a>(d: &mut Decls<'a>, found: &'a [(DeclId, FuncDef)]) {
    for (c, def) in found {
        let f = FnId(d.fns.len() as u32);
        let module = d.ty(*c).module;
        let marks = Marks { getter: has_mark(def, "property"), ..Marks::default() };
        d.fns.push(FnDecl { module, owner: FnOwner::Type(*c), def, is_static: false, is_std: def.name.name.starts_with("__"), nested: None, marks });
        d.types[c.0 as usize].implied.insert(def.name.name.clone(), f);
    }
}
