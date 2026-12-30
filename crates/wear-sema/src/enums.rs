//! Python's way to write an enum becomes an `enum` with the methods that Python gives it:
//!
//! ```text
//! class Status(Enum):              enum Status:
//!     NEW = "new"           =>         NEW, PAID
//!     PAID = "paid"                    @property
//!                                      def value(self): ...      # "new", "paid"
//!                                      def __str__(self): ...    # Status.NEW
//! ```
//!
//! `Status("paid")` calls `Status.__of__("paid")` and `Status["PAID"]` calls `Status.__named__("PAID")`.

use crate::decorate::{attr, call, ident, method, name, named_type, param, stmt};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

/// What the base class says about the members.
#[derive(Clone, Copy)]
pub struct Kind {
    /// They compare with numbers or texts, and have an order.
    like_value: bool,
    /// `str(x)` is the value.
    shows_value: bool,
    is_int: bool,
}

/// `str Enum` is what the parser makes of `class Mode(str, Enum)`.
pub fn kind(n: &str) -> Option<Kind> {
    let (like_value, shows_value, is_int) = match n {
        "Enum" => (false, false, false),
        "IntEnum" => (true, true, true),
        "StrEnum" => (true, true, false),
        "int Enum" => (true, false, true),
        "str Enum" => (true, false, false),
        _ => return None,
    };
    Some(Kind { like_value, shows_value, is_int })
}

fn text(s: &str, span: Span) -> Expr {
    Expr { kind: ExprKind::Str(s.into()), span }
}

fn ret(e: Expr) -> Stmt {
    let span = e.span;
    stmt(StmtKind::Return(Some(e)), span)
}

/// `auto()` counts on from the member before.
fn is_auto(e: &Expr) -> bool {
    let ExprKind::Call { callee, args } = &e.kind else { return false };
    let named = match &callee.kind {
        ExprKind::Name(n) => &**n == "auto",
        ExprKind::Attr { name, .. } => &*name.name == "auto",
        _ => false,
    };
    named && args.is_empty()
}

pub fn convert(c: ClassDef, kind: Kind, diags: &mut Vec<Diag>) -> EnumDef {
    let ClassDef { name: class, fields, mut methods, doc, span, .. } = c;
    if let Some(f) = methods.iter().find(|f| matches!(&*f.name.name, "__init__" | "__new__")) {
        diags.push(
            Diag::error(f.name.span, "the members of an enum are values, not objects", "anggota enum adalah nilai, bukan objek").help(
                "write a method or `@property` that looks at `self.value`, or an `enum` with fields",
                "tulis metode atau `@property` yang memakai `self.value`, atau `enum` dengan field",
            ),
        );
    }
    let mut last = 0;
    let mut members: Vec<(Ident, Expr)> = vec![];
    for f in fields {
        let Some(mut v) = f.default else { continue };
        if is_auto(&v) {
            last += 1;
            let auto = if kind.shows_value && !kind.is_int { ExprKind::Str((*f.name.name.to_lowercase()).into()) } else { ExprKind::Int(last as _) };
            v.kind = auto;
        } else if let ExprKind::Int(n) = v.kind {
            last = n as i64;
        }
        members.push((f.name, v));
    }
    let me = |span: Span| name("self", span);
    let member = |n: &Ident| attr(&class.name, n, n.span);
    let at = class.span;

    let arms = members.iter().map(|(n, v)| MatchArm {
        patterns: vec![Pattern { kind: PatternKind::Variant { path: vec![class.clone(), n.clone()], args: None }, span: n.span }],
        guard: None,
        body: vec![ret(v.clone())],
        span: n.span,
    });
    let value = vec![stmt(StmtKind::Match { subject: me(at), arms: arms.collect() }, at)];
    let mut value = method("value", vec![param("self", None, at)], None, value, at);
    if let Some(f) = Rc::get_mut(&mut value) {
        f.decorators.push(Decorator { expr: name("property", at), span: at });
    }

    // The members one after the other, as Python finds them.
    let search = |by_name: bool| -> Block {
        let mut body: Block = members
            .iter()
            .map(|(n, v)| {
                let wanted = if by_name { text(&n.name, n.span) } else { v.clone() };
                let test = Expr { kind: ExprKind::Compare(Box::new(name("value", n.span)), vec![(CmpOp::Eq, wanted)]), span: n.span };
                stmt(StmtKind::If { branches: vec![(test, vec![ret(member(n))])], orelse: None }, n.span)
            })
            .collect();
        let shown = FPart::Expr { expr: call(name("repr", at), vec![name("value", at)], at), spec: None };
        let (error, parts) = match by_name {
            true => ("KeyError", vec![shown]),
            false => ("ValueError", vec![shown, FPart::Lit(format!(" is not a valid {}", class.name).into())]),
        };
        let error = call(name(error, at), vec![Expr { kind: ExprKind::FString(parts), span: at }], at);
        body.push(stmt(StmtKind::Raise(Some(error), None), at));
        body
    };
    let fixed = |n: &str, ty: Option<TypeExpr>, body: Block| {
        let mut f = method(n, vec![param("value", ty, at)], Some(&class.name), body, at);
        if let Some(f) = Rc::get_mut(&mut f) {
            f.decorators.push(Decorator { expr: name("static", at), span: at });
        }
        f
    };
    let mut add = |f: Rc<FuncDef>| {
        if !methods.iter().any(|m| m.name.name == f.name.name) {
            methods.push(f);
        }
    };
    let field = |n: &str| attr("self", &ident(n, at), at);
    let shown = |e: Expr| FPart::Expr { expr: e, spec: None };
    let fstring = |parts: Vec<FPart>| Expr { kind: ExprKind::FString(parts), span: at };
    let special = |n: &str, ty: &str, e: Expr| method(n, vec![param("self", None, at)], Some(ty), vec![ret(e)], at);
    add(value);
    if !members.is_empty() {
        add(fixed("__of__", None, search(false)));
        add(fixed("__named__", Some(named_type("str", at)), search(true)));
    }
    let full = fstring(vec![FPart::Lit(format!("{}.", class.name).into()), shown(field("name"))]);
    add(special("__str__", "str", if !kind.shows_value { full } else { call(name("str", at), vec![field("value")], at) }));
    let repr = vec![
        FPart::Lit(format!("<{}.", class.name).into()),
        shown(field("name")),
        FPart::Lit(": ".into()),
        shown(call(name("repr", at), vec![field("value")], at)),
        FPart::Lit(">".into()),
    ];
    add(special("__repr__", "str", fstring(repr)));
    if kind.like_value {
        // `Level.HIGH == 3`, see `cmp_typed`.
        add(method("__plain__", vec![param("self", None, at)], None, vec![ret(field("value"))], at));
        let other = attr("other", &ident("value", at), at);
        let less = Expr { kind: ExprKind::Compare(Box::new(field("value")), vec![(CmpOp::Lt, other)]), span: at };
        add(method("__lt__", vec![param("self", None, at), param("other", Some(named_type(&class.name, at)), at)], Some("bool"), vec![ret(less)], at));
    }
    if kind.is_int {
        add(special("__int__", "int", field("value")));
    }
    let variants = members.into_iter().map(|(name, _)| VariantDef { name, fields: vec![] }).collect();
    EnumDef { name: class, generics: vec![], variants, methods, doc, span }
}
