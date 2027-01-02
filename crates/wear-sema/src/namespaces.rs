//! `types.SimpleNamespace(x=1, name="a")` makes a class from the names: every call with the same names gives
//! objects of the same class, and the types of the values are its type parameters.
//!
//! ```text
//! n = SimpleNamespace(x=1)  =>  n = SimpleNamespace.0(1, "a")
//! n.name = "a"
//! ```

use crate::decorate::{blocks_mut, call, ident, method, name, named_type, param, rewrite, stmt};
use crate::imported::{self, Imported};
use crate::modules::ModId;
use crate::scan::{self, Name};
use wear_syntax::map::HashMap;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

const CLASS: &str = "SimpleNamespace";

pub fn run(ast: &mut Module, imports: &HashMap<Span, ModId>, diags: &mut Vec<Diag>) {
    let Some((lib, ..)) = imported::find(ast, imports, "types", &[CLASS]) else { return };
    join(&mut ast.body, &lib);
    let mut classes: Vec<(Vec<Name>, Span)> = vec![];
    let mut f = |e: &mut Expr| {
        let span = e.span;
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        if lib.real(callee) != Some(CLASS) {
            return;
        }
        if args.iter().any(|a| a.name.is_none()) {
            diags.push(
                Diag::error(span, format!("`{CLASS}` takes names with values"), format!("`{CLASS}` menerima nama dengan nilainya"))
                    .help(format!("write `{CLASS}(x=1, y=2)`; use a dict if the names are known only when the program runs"), format!("tulis `{CLASS}(x=1, y=2)`; pakai dict jika namanya baru diketahui saat program berjalan")),
            );
            *e = Expr { kind: ExprKind::None, span };
            return;
        }
        let mut names: Vec<Name> = args.iter().filter_map(|a| a.name.as_ref()).map(|n| n.name.clone()).collect();
        // `SimpleNamespace(b=2, a=1)` has the class of `(a=1, b=2)` and shows its own order: keep them apart.
        names.dedup();
        let known = classes.iter().position(|c| c.0 == names);
        let i = known.unwrap_or_else(|| {
            classes.push((names, span));
            classes.len() - 1
        });
        **callee = name(&class_name(i), callee.span);
    };
    rewrite(&mut ast.body, &mut f);
    for s in &mut ast.body {
        if let StmtKind::Class(c) = &mut s.kind {
            for m in &mut Rc::make_mut(c).methods {
                rewrite(&mut Rc::make_mut(m).body, &mut f);
            }
        }
    }
    open_types(&mut ast.body, &lib);
    let at = ast.body.iter().rposition(|s| matches!(s.kind, StmtKind::Import(_))).map_or(0, |i| i + 1);
    let made: Vec<Stmt> = classes.iter().enumerate().map(|(i, (names, span))| stmt(StmtKind::Class(Rc::new(class(i, names, *span))), *span)).collect();
    ast.body.splice(at..at, made);
}

fn class_name(i: usize) -> String {
    format!("{CLASS}.{i}")
}

fn is_new(e: &Expr, lib: &Imported) -> bool {
    matches!(&e.kind, ExprKind::Call { callee, .. } if lib.real(callee) == Some(CLASS))
}

/// Attributes that are assigned directly after the call belong to it.
fn join(b: &mut Block, lib: &Imported) {
    let mut i = 0;
    while i < b.len() {
        let n = match &b[i].kind {
            StmtKind::Assign { targets, value } if is_new(value, lib) => match &targets[..] {
                [Expr { kind: ExprKind::Name(n), .. }] => Some(n.clone()),
                _ => None,
            },
            _ => None,
        };
        while let Some(n) = n.as_ref().filter(|_| i + 1 < b.len()) {
            let StmtKind::Assign { targets, value } = &b[i + 1].kind else { break };
            let [Expr { kind: ExprKind::Attr { obj, name: field, optional: false }, .. }] = &targets[..] else { break };
            if !matches!(&obj.kind, ExprKind::Name(o) if o == n) || scan::mentions(value, n) {
                break;
            }
            let new = Arg { name: Some(field.clone()), value: value.clone() };
            let StmtKind::Assign { value, .. } = &mut b[i].kind else { break };
            let ExprKind::Call { args, .. } = &mut value.kind else { break };
            if args.iter().any(|a| a.name.as_ref().is_none_or(|a| new.name.as_ref().is_some_and(|n| a.name == n.name))) {
                break;
            }
            args.push(new);
            b.remove(i + 1);
        }
        match &mut b[i].kind {
            StmtKind::Func(f) => join(&mut Rc::make_mut(f).body, lib),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| join(&mut Rc::make_mut(m).body, lib)),
            _ => blocks_mut(&mut b[i], &mut |b| join(b, lib)),
        }
        i += 1;
    }
}

/// `def f(n: SimpleNamespace)`: which class it is follows from the calls.
fn open_types(b: &mut Block, lib: &Imported) {
    let is = |t: &Option<TypeExpr>| matches!(t, Some(TypeExpr { kind: TypeExprKind::Name { path, .. }, .. }) if lib.real_type(path) == Some(CLASS));
    let open = |f: &mut Rc<FuncDef>| {
        let f = Rc::make_mut(f);
        f.params.iter_mut().filter(|p| is(&p.ty)).for_each(|p| p.ty = None);
        if is(&f.ret) {
            f.ret = None;
        }
        open_types(&mut f.body, lib);
    };
    for s in b {
        match &mut s.kind {
            StmtKind::Func(f) => open(f),
            StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(open),
            StmtKind::Decl { ty, value: Some(_), .. } if is(ty) => *ty = None,
            _ => blocks_mut(s, &mut |b| open_types(b, lib)),
        }
    }
}

fn class(i: usize, names: &[Name], at: Span) -> ClassDef {
    let types: Vec<String> = (0..names.len()).map(|i| format!("T{i}")).collect();
    let field = |of: &str, n: &Name| {
        let obj = Box::new(name(of, at));
        Expr { kind: ExprKind::Attr { obj, name: ident(n.clone(), at), optional: false }, span: at }
    };
    let assign = |n: &Name| stmt(StmtKind::Assign { targets: vec![field("self", n)], value: name(n, at) }, at);
    let mut params = vec![param("self", None, at)];
    params.extend(names.iter().zip(&types).map(|(n, t)| param(n.clone(), Some(named_type(t, at)), at)));
    let mut start: Block = names.iter().map(assign).collect();
    if start.is_empty() {
        start.push(stmt(StmtKind::Pass, at));
    }
    let mut shown = vec![FPart::Lit("namespace(".into())];
    for (i, n) in names.iter().enumerate() {
        shown.push(FPart::Lit(format!("{}{n}=", if i > 0 { ", " } else { "" }).into()));
        shown.push(FPart::Expr { expr: call(name("repr", at), vec![field("self", n)], at), spec: None });
    }
    shown.push(FPart::Lit(")".into()));
    let result = |e: Expr| vec![stmt(StmtKind::Return(Some(e)), at)];
    let same = names.iter().map(|n| Expr { kind: ExprKind::Compare(Box::new(field("self", n)), vec![(CmpOp::Eq, field("o", n))]), span: at });
    let same = same.reduce(|a, b| Expr { kind: ExprKind::And(Box::new(a), Box::new(b)), span: at });
    let itself = {
        let args = types.iter().map(|t| named_type(t, at)).collect();
        TypeExpr { kind: TypeExprKind::Name { path: vec![ident(class_name(i), at)], args }, span: at }
    };
    ClassDef {
        name: ident(class_name(i), at),
        generics: types.iter().map(|t| ident(t.as_str(), at)).collect(),
        is_struct: false,
        base: None,
        more: vec![],
        unsaid: vec![],
        options: vec![],
        protocol: false,
        fields: names.iter().zip(&types).map(|(n, t)| FieldDef { name: ident(n.clone(), at), ty: Some(named_type(t, at)), default: None }).collect(),
        consts: vec![],
        methods: vec![
            method("__init__", params, None, start, at),
            method("__repr__", vec![param("self", None, at)], Some("str"), result(Expr { kind: ExprKind::FString(shown), span: at }), at),
            method(
                "__eq__",
                vec![param("self", None, at), param("o", Some(itself), at)],
                Some("bool"),
                result(same.unwrap_or(Expr { kind: ExprKind::Bool(true), span: at })),
                at,
            ),
        ],
        decorators: vec![],
        doc: None,
        span: at,
    }
}
