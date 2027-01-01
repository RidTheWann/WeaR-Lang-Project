//! `self.start = time.time()` in a method other than `__init__`: Python makes the attribute then. Here the class has the
//! field from the beginning, without a value until then: the storage is optional, and reading it looks whether there is one
//! (`Checker::late_read`). The same holds for `node.seen = True` anywhere else. With `--strict` every field gets its first value in `__init__`.

use crate::decls::*;
use crate::modules::Loaded;
use crate::scan::{self, Name};
use crate::ty::DeclId;
use std::collections::HashSet;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

/// `node.seen = True` in code that is not a method of the class: the checker finds these.
pub type Outside = (DeclId, Name, Span);

/// Adds the fields of the classes `ids` of one module, after those that `__init__` introduces.
pub fn add<'a>(d: &mut Decls<'a>, l: &'a Loaded, ids: &[usize], outside: &[Outside]) {
    let mut ids: Vec<DeclId> = ids.iter().map(|&i| DeclId(i as u32)).collect();
    ids.retain(|&i| d.ty(i).kind == TypeKind::Class && !d.ty(i).frozen && !l.mods[d.ty(i).module.0 as usize].is_std);
    // A field of a base class is one of its subclasses, too.
    ids.sort_by_key(|&i| std::iter::successors(d.ty(i).base_decl, |b| d.ty(*b).base_decl).take(d.types.len()).count());
    let mut read = None;
    for i in ids {
        // `self.state = self.idle` in `__init__`: the method is given away before the field has its value.
        for o in outside.iter().filter(|o| o.0 == i) {
            let own = d.types[i.0 as usize].fields.iter_mut().find(|f| f.name == o.1 && f.default.is_none());
            if let Some(f) = own {
                f.late = !f.ty.is_some_and(may_be_none);
                f.default = Some(nothing(l, f.span));
            }
        }
        let mut fns: Vec<FnId> = d.ty(i).methods.iter().filter(|m| &**m.0 != "__init__").flat_map(|m| m.1.iter().copied()).collect();
        fns.sort_by_key(|f| f.0);
        let mut found = vec![];
        for f in fns {
            let f = d.func(f);
            if !f.is_static && f.def.cls.is_none() && !scan::meant_as_init(f.def) {
                assigned(&f.def.body, &mut found);
            }
        }
        for o in outside.iter().filter(|o| o.0 == i) {
            // `self.pen = Pen()` in an `__init__` that runs `__setattr__` before
            match d.types[i.0 as usize].fields.iter_mut().find(|f| f.name == o.1 && f.default.is_none()) {
                Some(f) => (f.default, f.late) = (Some(l.nothing.get_or_init(|| Expr { kind: ExprKind::None, span: o.2 })), true),
                None => found.push((o.1.clone(), o.2, None)),
            }
        }
        for (name, span, ty) in found {
            let line = || std::iter::successors(Some(i), |c| d.ty(*c).base_decl).take(d.types.len());
            let known = d.has_field(i, &name)
                || d.find_method(i, &name).is_some()
                || d.find_method(i, &setter_name(&name)).is_some()
                || line().any(|c| d.ty(c).consts.iter().any(|c| c.0 == name));
            if known || defined_below(d, i, &name) {
                continue;
            }
            // `self.nmae = name`: nothing reads it, and there is a field with almost the same name.
            let others = line().flat_map(|c| d.ty(c).fields.iter()).map(|f| &*f.name);
            if scan::best_match(&name, others).is_some() && !read.get_or_insert_with(|| all_read(l)).contains(&name) {
                continue;
            }
            // A subclass that gives it a value in its `__init__` means the same field.
            let mut ty = ty;
            let mut below = d.ty(i).children.clone();
            while let Some(c) = below.pop() {
                let c = &mut d.types[c.0 as usize];
                if let Some(at) = c.fields.iter().position(|f| f.name == name) {
                    ty = ty.or(c.fields[at].ty);
                    // `n = 1` in the body of the subclass is what its objects have from the start.
                    if c.fields[at].default.is_none() {
                        c.fields.remove(at);
                    }
                }
                below.extend(&c.children);
            }
            let default = Some(nothing(l, span));
            d.types[i.0 as usize].fields.push(FieldDecl { name, ty, default, span, late: !ty.is_some_and(may_be_none) });
        }
    }
}

fn nothing(l: &Loaded, span: Span) -> &Expr {
    l.nothing.get_or_init(|| Expr { kind: ExprKind::None, span })
}

fn may_be_none(t: &TypeExpr) -> bool {
    matches!(t.kind, TypeExprKind::Optional(_) | TypeExprKind::Weak(_))
}

/// A subclass has a method, property or constant of this name: `shape.side = 5` runs the setter of `Square` then.
pub fn defined_below(d: &Decls, i: DeclId, name: &Name) -> bool {
    let own = |c: &TypeDecl| {
        let methods = [name.clone(), setter_name(name).into()];
        methods.iter().any(|m| c.methods.contains_key(m)) || c.consts.iter().any(|c| c.0 == *name)
    };
    d.ty(i).children.iter().any(|&c| own(d.ty(c)) || defined_below(d, c, name))
}

/// The fields of `self` that a method assigns, also in functions inside it.
fn assigned<'a>(b: &'a Block, out: &mut Vec<(Name, Span, Option<&'a TypeExpr>)>) {
    scan::init_fields(b, out);
    fn inner<'a>(b: &'a Block, out: &mut Vec<(Name, Span, Option<&'a TypeExpr>)>) {
        for s in b {
            match &s.kind {
                StmtKind::Func(f) if f.params.iter().all(|p| &*p.name.name != "self") => assigned(&f.body, out),
                _ => scan::child_blocks(s).into_iter().for_each(|b| inner(b, out)),
            }
        }
    }
    inner(b, out);
}

/// Names of attributes that the program reads somewhere.
fn all_read(l: &Loaded) -> HashSet<Name> {
    fn expr(e: &Expr, out: &mut HashSet<Name>) {
        if let ExprKind::Attr { name, .. } = &e.kind {
            out.insert(name.name.clone());
        }
        if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &e.kind {
            block(b, out);
        }
        scan::each_child(e, &mut |c| expr(c, out));
    }
    fn target(t: &Expr, out: &mut HashSet<Name>) {
        match &t.kind {
            ExprKind::Attr { obj, .. } => expr(obj, out),
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter().for_each(|t| target(t, out)),
            _ => expr(t, out),
        }
    }
    fn block(b: &Block, out: &mut HashSet<Name>) {
        for s in b {
            match &s.kind {
                StmtKind::Assign { targets, value } => {
                    targets.iter().for_each(|t| target(t, out));
                    expr(value, out);
                }
                StmtKind::Decl { target: t, value, .. } => {
                    target(t, out);
                    value.iter().for_each(|v| expr(v, out));
                }
                StmtKind::Func(f) => block(&f.body, out),
                StmtKind::Class(c) => c.methods.iter().for_each(|m| block(&m.body, out)),
                _ => scan::stmt_exprs(s).into_iter().for_each(|e| expr(e, out)),
            }
            scan::child_blocks(s).into_iter().for_each(|b| block(b, out));
        }
    }
    let mut out = HashSet::new();
    l.mods.iter().filter(|m| !m.is_std).for_each(|m| block(&m.ast.body, &mut out));
    out
}
