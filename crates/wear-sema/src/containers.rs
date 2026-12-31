//! `class Settings(dict)`, `class Stack(list)`: classes that are a container.
//!
//! A list or dict of the language has no place for more fields and methods, so the class gets the base class
//! `UserDict` or `UserList` of the library, which keeps the container in a field. Where the program wants a dict or a
//! list, such an object gives that one (`__held__`), so both see each other's changes.
//!
//! ```text
//! class Settings(dict):                    from collections import UserDict as __UserDict
//!     def __getitem__(self, k):            class Settings(__UserDict):
//!         return dict.get(self, k, "")         def __getitem__(self, k):
//!                                                  return __UserDict.get(self, k, "")
//! ```

use crate::decorate::{call, ident, method, name, param, rewrite, stmt};
use crate::scan::Name;
use std::collections::HashSet;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

const BASES: [(&[&str], &str, &str); 2] = [(&["dict", "kamus", "Dict"], "UserDict", "__UserDict"), (&["list", "daftar", "List"], "UserList", "__UserList")];

pub fn module(body: &mut Block) {
    let own: HashSet<Name> = body.iter().filter_map(defined).collect();
    let mut used: Vec<(&str, &str, Span)> = vec![];
    for s in body.iter_mut() {
        let StmtKind::Class(c) = &mut s.kind else { continue };
        let Some(base) = &c.base else { continue };
        let TypeExprKind::Name { path, .. } = &base.kind else { continue };
        let Some((written, what, new)) = BASES.iter().find(|b| path.len() == 1 && b.0.contains(&&*path[0].name) && !own.contains(&path[0].name)) else { continue };
        let at = base.span;
        let c = Rc::make_mut(c);
        if let Some(TypeExpr { kind: TypeExprKind::Name { path, .. }, .. }) = &mut c.base {
            path[0].name = (*new).into();
        }
        if used.iter().all(|u| u.0 != *what) {
            used.push((what, new, at));
        }
        if *what == "UserDict" {
            own_attributes(c);
        }
        for m in &mut c.methods {
            // `dict.__init__(self, ...)`
            rewrite(&mut Rc::make_mut(m).body, &mut |e| {
                let ExprKind::Call { callee, args } = &mut e.kind else { return };
                let is_self = matches!(args.first(), Some(Arg { name: None, value: Expr { kind: ExprKind::Name(n), .. } }) if &**n == "self");
                if let (true, ExprKind::Attr { obj, .. }) = (is_self, &mut callee.kind) {
                    if matches!(&obj.kind, ExprKind::Name(n) if written.contains(&&**n)) {
                        **obj = name(new, obj.span);
                    }
                }
            });
        }
    }
    for (what, new, at) in used {
        // Nothing else in this file has the place in front of the base class.
        let at = Span { hi: at.lo, ..at };
        let import = Import::From { path: vec![ident("collections", at)], names: vec![(ident(what, at), Some(ident(new, at)))] };
        body.insert(0, Stmt { kind: StmtKind::Import(import), span: at });
    }
}

/// `self.__dict__ = self`: the attributes are the entries. Methods for that take the place of the line.
fn own_attributes(c: &mut ClassDef) {
    let is_self = |e: &Expr| matches!(&e.kind, ExprKind::Name(n) if &**n == "self");
    let is_line = |s: &Stmt| {
        matches!(&s.kind, StmtKind::Assign { targets, value } if is_self(value) && targets.len() == 1
            && matches!(&targets[0].kind, ExprKind::Attr { obj, name, .. } if is_self(obj) && &*name.name == "__dict__"))
    };
    let mut place = None;
    for m in &mut c.methods {
        if let Some(i) = m.body.iter().position(is_line) {
            place = Some(m.body[i].span);
            let m = Rc::make_mut(m);
            m.body[i].kind = StmtKind::Pass;
        }
    }
    let Some(at) = place else { return };
    let var = |n: &str| name(n, at);
    let entry = || Expr { kind: ExprKind::Index { obj: Box::new(var("self")), index: Box::new(var("name")) }, span: at };
    let has = |c: &ClassDef, n: &str| c.methods.iter().any(|m| &*m.name.name == n);
    if !has(c, "__getattr__") {
        let body = vec![
            stmt(StmtKind::If { branches: vec![(Expr { kind: ExprKind::Compare(Box::new(var("name")), vec![(CmpOp::NotIn, var("self"))]), span: at }, vec![
                stmt(StmtKind::Raise(Some(call(var("AttributeError"), vec![var("name")], at)), None), at),
            ])], orelse: None }, at),
            stmt(StmtKind::Return(Some(entry())), at),
        ];
        c.methods.push(method("__getattr__", vec![param("self", None, at), param("name", None, at)], None, body, at));
    }
    if !has(c, "__setattr__") {
        let body = vec![stmt(StmtKind::Assign { targets: vec![entry()], value: var("value") }, at)];
        c.methods.push(method("__setattr__", vec![param("self", None, at), param("name", None, at), param("value", None, at)], None, body, at));
    }
}

fn defined(s: &Stmt) -> Option<Name> {
    match &s.kind {
        StmtKind::Class(c) => Some(c.name.name.clone()),
        StmtKind::Func(f) => Some(f.name.name.clone()),
        _ => None,
    }
}
