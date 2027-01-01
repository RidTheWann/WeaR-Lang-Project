//! `raise ParseFailed("no digits", 7)`: an error with several arguments, where neither the class nor its base
//! classes have an `__init__`. The library keeps only the message of an error; for programs that do this the class
//! of all errors gets a place for the arguments, and `e.args` is a tuple of `Json`.
//!
//! ```text
//! E("a", 7)                        json.__error_with(E(), ("a", 7))
//! super().__init__("a", 7)         json.__error_with(self, ("a", 7))
//! e.args                           json.__error_args(e)
//! ```

use crate::decorate::{call, ident, name, named_type, rewrite, stmt, blocks_mut, attr};
use crate::modules::{Loaded, ModId};
use crate::scan::Name;
use std::collections::HashMap;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

const LIB: &str = "json.errors";
const HIDDEN: &str = "args.target";
const MORE: &str = "__more";
/// What an error keeps besides the fields that `Problem("text", 5)` may give.
pub const HIDDEN_FIELDS: [&str; 3] = ["__many", MORE, crate::modules::CAUSE];

struct Class {
    base: Option<Name>,
    init: bool,
}

/// True if the program makes such errors. The module `json` has to be there then: see [`import`].
pub fn run(l: &mut Loaded) -> bool {
    let mut classes: HashMap<Name, Class> = HashMap::new();
    for m in l.mods.iter() {
        for s in &m.ast.body {
            let StmtKind::Class(c) = &s.kind else { continue };
            let base = c.base.as_ref().and_then(|b| match &b.kind {
                TypeExprKind::Name { path, .. } => path.last().map(|p| p.name.clone()),
                _ => None,
            });
            // The library makes the text of a KeyError from one key.
            let init = &*c.name.name != "KeyError" && c.methods.iter().any(|m| &*m.name.name == "__init__");
            // `code: int` in the class is a parameter.
            let init = init || c.fields.iter().any(|f| f.ty.is_some()) && !matches!(&*c.name.name, "Error" | "KeyError");
            classes.insert(c.name.name.clone(), Class { base, init });
        }
    }
    let plain = |n: &Name| {
        let mut at = n.clone();
        for _ in 0..100 {
            if matches!(&*at, "Exception" | "BaseException" | "Error") {
                return true;
            }
            match classes.get(&at) {
                Some(Class { base: Some(b), init: false }) => at = b.clone(),
                _ => return false,
            }
        }
        false
    };
    let several = |args: &[Arg]| args.len() > 1 && args.iter().all(|a| a.name.is_none() && !matches!(a.value.kind, ExprKind::Star(_)));
    let mut found = false;
    for m in l.mods.iter_mut().filter(|m| !m.is_std) {
        rewrite_with_class(&mut m.ast.body, None, &mut |e, class| {
            let span = e.span;
            let ExprKind::Call { callee, args } = &mut e.kind else { return };
            let object = match &callee.kind {
                ExprKind::Name(n) if several(args) && plain(n) => call(name(n, span), vec![], span),
                ExprKind::Attr { obj, name: f, .. } if &*f.name == "__init__" => match &obj.kind {
                    ExprKind::Call { callee, args: none } if none.is_empty() && matches!(&callee.kind, ExprKind::Name(n) if &**n == "super") => {
                        let base = class.and_then(|c| classes.get(c)).and_then(|c| c.base.as_ref());
                        if !several(args) || !base.is_some_and(&plain) {
                            return;
                        }
                        name("self", span)
                    }
                    ExprKind::Name(n) if several(args) && args.len() > 2 && plain(n) => args.remove(0).value,
                    _ => return,
                },
                _ => return,
            };
            found = true;
            let values = std::mem::take(args).into_iter().map(|a| a.value).collect();
            let values = Expr { kind: ExprKind::Tuple(values), span };
            *e = call(attr(LIB, &ident("__error_with", span), span), vec![object, values], span);
        });
    }
    if !found {
        return false;
    }
    for m in l.mods.iter_mut().filter(|m| !m.is_std) {
        targets(&mut m.ast.body, "args", HIDDEN);
        rewrite_with_class(&mut m.ast.body, None, &mut |e, _| {
            let span = e.span;
            if let ExprKind::Attr { obj, name: f, optional: false } = &mut e.kind {
                if &*f.name == "args" {
                    let x = std::mem::replace(&mut **obj, Expr { kind: ExprKind::None, span });
                    *e = call(attr(LIB, &ident("__error_args", span), span), vec![x], span);
                }
            }
        });
        targets(&mut m.ast.body, HIDDEN, "args");
    }
    let is_error = |s: &&mut Stmt| matches!(&s.kind, StmtKind::Class(c) if &*c.name.name == "Error");
    if let Some(StmtKind::Class(c)) = l.mods[0].ast.body.iter_mut().find(is_error).map(|s| &mut s.kind) {
        let at = c.name.span;
        let ty = TypeExpr { kind: TypeExprKind::Optional(Box::new(named_type("Error", at))), span: at };
        Rc::make_mut(c).fields.push(FieldDef { name: ident(MORE, at), ty: Some(ty), default: Some(Expr { kind: ExprKind::None, span: at }) });
    }
    true
}

/// Gives every module of the program the module `json` under a name of its own.
pub fn import(l: &mut Loaded) {
    let Some(json) = l.mods.iter().position(|m| m.is_std && m.name == "json") else { return };
    for m in l.mods.iter_mut().filter(|m| !m.is_std) {
        let Some(at) = m.ast.body.last().map(|s| s.span) else { continue };
        // An empty span differs from that of every other import.
        let here = Span { lo: at.hi, ..at };
        l.imports.insert(here, ModId(json as u32));
        m.ast.body.insert(0, stmt(StmtKind::Import(Import::Module { path: vec![ident("json", here)], alias: Some(ident(LIB, here)) }), here));
    }
}

/// `rewrite` that knows the class around an expression.
fn rewrite_with_class(b: &mut Block, class: Option<&Name>, f: &mut dyn FnMut(&mut Expr, Option<&Name>)) {
    for s in b.iter_mut() {
        if let StmtKind::Class(c) = &mut s.kind {
            let c = Rc::make_mut(c);
            let own = c.name.name.clone();
            for m in &mut c.methods {
                rewrite(&mut Rc::make_mut(m).body, &mut |e| f(e, Some(&own)));
            }
        }
    }
    let at: Vec<usize> = (0..b.len()).rev().filter(|i| matches!(b[*i].kind, StmtKind::Class(_))).collect();
    let classes: Vec<(usize, Stmt)> = at.into_iter().map(|i| (i, b.remove(i))).collect();
    rewrite(b, &mut |e| f(e, class));
    classes.into_iter().rev().for_each(|(i, s)| b.insert(i, s));
}

/// Renames the attribute `from` where it is assigned or called, so that only the places that read it keep the name.
fn targets(b: &mut Block, from: &str, to: &str) {
    fn rename(e: &mut Expr, from: &str, to: &str) {
        match &mut e.kind {
            ExprKind::Attr { name, .. } if &*name.name == from => name.name = to.into(),
            ExprKind::Tuple(ts) | ExprKind::List(ts) => ts.iter_mut().for_each(|t| rename(t, from, to)),
            ExprKind::Star(t) => rename(t, from, to),
            _ => {}
        }
    }
    rewrite(b, &mut |e| {
        match &mut e.kind {
            ExprKind::Call { callee, .. } => rename(callee, from, to),
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => targets(Rc::make_mut(b), from, to),
            _ => {}
        }
    });
    for s in b {
        match &mut s.kind {
            StmtKind::Assign { targets, .. } => targets.iter_mut().for_each(|t| rename(t, from, to)),
            StmtKind::AugAssign { target, .. } | StmtKind::Decl { target, .. } | StmtKind::For { target, .. } => rename(target, from, to),
            StmtKind::Del(t) => rename(t, from, to),
            StmtKind::Func(f) => targets(&mut Rc::make_mut(f).body, from, to),
            StmtKind::Extend(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| targets(&mut Rc::make_mut(m).body, from, to)),
            StmtKind::Enum(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| targets(&mut Rc::make_mut(m).body, from, to)),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| targets(&mut Rc::make_mut(m).body, from, to)),
            _ => {}
        }
        blocks_mut(s, &mut |b| targets(b, from, to));
    }
}
