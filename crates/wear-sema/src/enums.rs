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
//!
//! The members of a `Flag` can be combined, so it is a frozen struct with one int and a constant for
//! each member; `for p in Perm` calls `Perm.__values__()`.

use crate::decorate::{attr, call, ident, method, name, named_type, param, rewrite, rewrite_expr, stmt};
use crate::inner_classes::last;
use crate::scan::Name;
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
    is_flag: bool,
}

/// `str Enum` is what the parser makes of `class Mode(str, Enum)`.
pub fn kind(n: &str) -> Option<Kind> {
    let (like_value, shows_value, is_int) = match n {
        "Flag" => (false, false, false),
        "IntFlag" => (true, true, true),
        "Enum" => (false, false, false),
        "IntEnum" => (true, true, true),
        "StrEnum" => (true, true, false),
        "int Enum" => (true, false, true),
        "str Enum" => (true, false, false),
        _ => return None,
    };
    Some(Kind { like_value, shows_value, is_int, is_flag: n.ends_with("Flag") })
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

/// The value of `A | 4` or `1 << 3`, if it can be known here.
fn int_value(e: &Expr) -> Option<i64> {
    match &e.kind {
        ExprKind::Int(n) => i64::try_from(*n).ok(),
        ExprKind::Unary(UnOp::Neg, a) => int_value(a)?.checked_neg(),
        ExprKind::Unary(UnOp::BitNot, a) => Some(!int_value(a)?),
        ExprKind::Binary(op, a, b) => {
            let (a, b) = (int_value(a)?, int_value(b)?);
            match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                BinOp::BitOr => Some(a | b),
                BinOp::BitAnd => Some(a & b),
                BinOp::BitXor => Some(a ^ b),
                BinOp::Shl if (0..63).contains(&b) => a.checked_mul(1 << b),
                BinOp::Shr if (0..64).contains(&b) => Some(a >> b),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Two values that are written in the program are the same one.
fn same(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Str(a), ExprKind::Str(b)) => a == b,
        (ExprKind::Float(a), ExprKind::Float(b)) => a == b,
        (ExprKind::Bool(a), ExprKind::Bool(b)) => a == b,
        (ExprKind::Tuple(a), ExprKind::Tuple(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
        _ => matches!((int_value(a), int_value(b)), (Some(a), Some(b)) if a == b),
    }
}

fn int(n: i64, span: Span) -> Expr {
    let abs = Expr { kind: ExprKind::Int(n.unsigned_abs()), span };
    if n < 0 { Expr { kind: ExprKind::Unary(UnOp::Neg, abs.into()), span } } else { abs }
}

/// Names and values of the members in the order of the class.
fn members(class: &str, fields: Vec<FieldDef>, kind: Kind) -> Vec<(Ident, Expr)> {
    let mut members: Vec<(Ident, Expr)> = vec![];
    let mut last = 0;
    for f in fields {
        let Some(mut v) = f.default else { continue };
        // `RW = R | W`: the members before it stand for their values.
        rewrite_expr(&mut v, &mut |e| {
            let n = match &e.kind {
                ExprKind::Name(n) => Some(n),
                ExprKind::Attr { obj, name, .. } if matches!(&obj.kind, ExprKind::Name(c) if **c == *class) => Some(&name.name),
                _ => None,
            };
            if let Some(n) = n {
                if let Some(m) = members.iter().find(|m| m.0.name == *n) {
                    e.kind = m.1.kind.clone();
                }
            }
        });
        if is_auto(&v) {
            last = match kind.is_flag {
                true => 64 - i64::from(members.iter().filter_map(|m| int_value(&m.1)).fold(0, |a, b| a.max(b)).leading_zeros()),
                false => last + 1,
            };
            v.kind = match (kind.is_flag, kind.shows_value && !kind.is_int) {
                (true, _) => ExprKind::Int(1 << last.min(62)),
                (_, true) => ExprKind::Str((*f.name.name.to_lowercase()).into()),
                _ => ExprKind::Int(last as _),
            };
        } else if let Some(n) = int_value(&v) {
            last = n;
            if kind.is_flag || !matches!(v.kind, ExprKind::Int(_)) {
                v = int(n, v.span);
            }
        }
        members.push((f.name, v));
    }
    members
}

/// `def __init__(self, mass, radius): self.mass = mass`: every attribute becomes a property that
/// computes it from the value. Gives the method back if it does more than that.
fn attributes(init: Rc<FuncDef>) -> Result<Vec<Rc<FuncDef>>, Rc<FuncDef>> {
    let at = init.name.span;
    let mut out = vec![];
    let params: Vec<Expr> = init.params.iter().skip(1).map(|p| name(&p.name.name, at)).collect();
    if params.is_empty() || init.params.iter().any(|p| p.star || p.named || p.default.is_some()) {
        return Err(init);
    }
    for s in &init.body {
        let (target, ty, value) = match &s.kind {
            StmtKind::Assign { targets, value } if targets.len() == 1 => (&targets[0], None, value),
            StmtKind::Decl { target, ty, value: Some(value), .. } => (target, ty.clone(), value),
            StmtKind::Pass | StmtKind::Expr(Expr { kind: ExprKind::Str(_), .. }) => continue,
            _ => return Err(init),
        };
        let ExprKind::Attr { obj, name: field, .. } = &target.kind else { return Err(init) };
        if !matches!(&obj.kind, ExprKind::Name(n) if &**n == "self") {
            return Err(init);
        }
        let all = if params.len() == 1 { params[0].clone() } else { Expr { kind: ExprKind::Tuple(params.clone()), span: at } };
        let take = StmtKind::Assign { targets: vec![all], value: attr("self", &ident("value", at), at) };
        let mut f = method(&field.name, vec![param("self", None, at)], None, vec![stmt(take, at), ret(value.clone())], at);
        if let Some(f) = Rc::get_mut(&mut f) {
            f.ret = ty;
            f.decorators.push(Decorator { expr: name("property", at), span: at });
        }
        out.push(f);
    }
    Ok(out)
}

/// In a method of an enum `type(self)` is the enum, not only its name.
fn own_class(methods: &mut [Rc<FuncDef>], class: &Name) {
    let is_type = |e: &Expr| match &e.kind {
        ExprKind::Call { callee, args } => {
            matches!(&callee.kind, ExprKind::Name(n) if &**n == "type") && matches!(&args[..], [a] if matches!(&a.value.kind, ExprKind::Name(n) if &**n == "self"))
        }
        ExprKind::Attr { obj, name, .. } => &*name.name == "__class__" && matches!(&obj.kind, ExprKind::Name(n) if &**n == "self"),
        _ => false,
    };
    let fix = |e: &mut Expr| {
        if is_type(e) {
            e.kind = ExprKind::Name(class.clone());
        }
    };
    let fix_loop = |s: &mut Block| {
        fn walk(b: &mut Block, f: &dyn Fn(&mut Expr)) {
            for s in b {
                if let StmtKind::For { iter, .. } = &mut s.kind {
                    f(iter);
                }
                crate::decorate::blocks_mut(s, &mut |b| walk(b, f));
            }
        }
        walk(s, &fix);
    };
    for m in methods {
        let m = Rc::make_mut(m);
        fix_loop(&mut m.body);
        rewrite(&mut m.body, &mut |e| match &mut e.kind {
            ExprKind::Call { callee, args } => {
                fix(callee);
                if matches!(&callee.kind, ExprKind::Name(n) if matches!(&**n, "list" | "tuple" | "set" | "len" | "sorted" | "reversed" | "enumerate" | "iter")) {
                    args.iter_mut().for_each(|a| fix(&mut a.value));
                }
            }
            ExprKind::Index { obj, .. } => fix(obj),
            ExprKind::Attr { obj, name, .. } if &*name.name != "__name__" => fix(obj),
            ExprKind::ListComp { clauses, .. }
            | ExprKind::SetComp { clauses, .. }
            | ExprKind::GenExp { clauses, .. }
            | ExprKind::DictComp { clauses, .. } => {
                for c in clauses {
                    if let CompClause::For { iter, .. } = c {
                        fix(iter);
                    }
                }
            }
            _ => {}
        });
    }
}

/// `more`: the methods of an enum without members that this one inherits from.
pub fn convert(c: ClassDef, kind: Kind, more: Vec<Rc<FuncDef>>, diags: &mut Vec<Diag>) -> StmtKind {
    let ClassDef { name: class, fields, mut methods, doc, span, .. } = c;
    let own: Vec<Name> = methods.iter().map(|m| m.name.name.clone()).collect();
    methods.extend(more.into_iter().filter(|m| !own.contains(&m.name.name)));
    if let Some(i) = methods.iter().position(|f| matches!(&*f.name.name, "__init__" | "__new__")) {
        let f = methods.remove(i);
        let found = if &*f.name.name == "__init__" && !kind.is_flag { attributes(f) } else { Err(f) };
        match found {
            Ok(more) => methods.extend(more),
            Err(f) => diags.push(
                Diag::error(
                    f.name.span,
                    format!("`{}` of an enum can only give names to the parts of the value", f.name.name),
                    format!("`{}` pada enum hanya bisa menamai bagian-bagian nilainya", f.name.name),
                )
                .help(
                    "write `self.name = ...` for each of them, or a method or `@property` that looks at `self.value`",
                    "tulis `self.nama = ...` untuk masing-masing, atau metode atau `@property` yang memakai `self.value`",
                ),
            ),
        }
    }
    own_class(&mut methods, &class.name);
    let all = members(&class.name, fields, kind);
    if kind.is_flag {
        return StmtKind::Class(Rc::new(flags(class, all, methods, kind, doc, span, diags)));
    }
    let order: Vec<(Ident, Expr)> = all.clone();
    // A member with the value of an earlier one is another name for it.
    let mut members: Vec<(Ident, Expr)> = vec![];
    let mut also: Vec<Vec<Ident>> = vec![];
    for (n, v) in all {
        match members.iter().position(|m| same(&m.1, &v)) {
            Some(i) => also[i].push(n),
            None => {
                members.push((n, v));
                also.push(vec![]);
            }
        }
    }
    let me = |span: Span| name("self", span);
    let member = |n: &Ident| attr(&class.name, n, n.span);
    let at = class.span;

    let arms = members.iter().map(|(n, v)| MatchArm {
        patterns: vec![Pattern { kind: PatternKind::Variant { path: vec![class.clone(), n.clone()], args: None, value: None }, span: n.span }],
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
    let first = |v: &Expr| members.iter().find(|m| same(&m.1, v)).map(|m| &m.0);
    let names = || order.iter().filter_map(|(n, v)| Some((n.clone(), first(v)?)));
    let find = |wanted: Expr, n: &Ident| {
        let test = Expr { kind: ExprKind::Compare(Box::new(name("value", n.span)), vec![(CmpOp::Eq, wanted)]), span: n.span };
        stmt(StmtKind::If { branches: vec![(test, vec![ret(member(n))])], orelse: None }, n.span)
    };
    let shown_value = || FPart::Expr { expr: call(name("repr", at), vec![name("value", at)], at), spec: None };
    let raise = |error: &str, parts: Vec<FPart>| {
        let error = call(name(error, at), vec![Expr { kind: ExprKind::FString(parts), span: at }], at);
        stmt(StmtKind::Raise(Some(error), None), at)
    };
    let by_name = || -> Block {
        let mut body: Block = names().map(|(n, m)| find(text(&n.name, n.span), m)).collect();
        // The key itself: `KeyError` shows it with quotes.
        body.push(stmt(StmtKind::Raise(Some(call(name("KeyError", at), vec![name("value", at)], at)), None), at));
        body
    };
    let by_value = |missing: bool| -> Block {
        let mut body: Block = members.iter().map(|(n, v)| find(v.clone(), n)).collect();
        if missing {
            // `_missing_` may know another way to find the member.
            let found = call(attr(&class.name, &ident("_missing_", at), at), vec![name("value", at)], at);
            body.push(stmt(StmtKind::Assign { targets: vec![name("__found", at)], value: found }, at));
            let none = Expr { kind: ExprKind::None, span: at };
            let test = Expr { kind: ExprKind::Compare(Box::new(name("__found", at)), vec![(CmpOp::IsNot, none)]), span: at };
            body.push(stmt(StmtKind::If { branches: vec![(test, vec![ret(name("__found", at))])], orelse: None }, at));
        }
        body.push(raise("ValueError", vec![shown_value(), FPart::Lit(format!(" is not a valid {}", class.name).into())]));
        body
    };
    let fixed = |n: &str, params: Vec<Param>, ty: Option<&str>, body: Block| {
        let mut f = method(n, params, ty, body, at);
        if let Some(f) = Rc::get_mut(&mut f) {
            f.decorators.push(Decorator { expr: name("static", at), span: at });
        }
        f
    };
    let missing = methods.iter().any(|m| &*m.name.name == "_missing_");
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
        add(fixed("__of__", vec![param("value", None, at)], Some(&class.name), by_value(missing)));
        add(fixed("__named__", vec![param("value", Some(named_type("str", at)), at)], Some(&class.name), by_name()));
        let all = names().map(|(n, m)| (Some(text(&n.name, at)), member(m))).collect();
        add(fixed("__members__", vec![], None, vec![ret(Expr { kind: ExprKind::Dict(all), span: at })]));
    }
    let full = fstring(vec![FPart::Lit(format!("{}.", last(&class.name)).into()), shown(field("name"))]);
    add(special("__str__", "str", if !kind.shows_value { full } else { call(name("str", at), vec![field("value")], at) }));
    let repr = vec![
        FPart::Lit(format!("<{}.", last(&class.name)).into()),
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
    let variants = members.into_iter().zip(also).map(|((name, _), also)| VariantDef { name, fields: vec![], also }).collect();
    StmtKind::Enum(Rc::new(EnumDef { name: class, generics: vec![], variants, methods, doc, span }))
}

/// `class Perm(Flag)`; `__Flag` in the library does the work.
fn flags(class: Ident, all: Vec<(Ident, Expr)>, own: Vec<Rc<FuncDef>>, kind: Kind, doc: Option<String>, span: Span, diags: &mut Vec<Diag>) -> ClassDef {
    let at = class.span;
    let mut values: Vec<(Ident, i64)> = vec![];
    for (n, v) in all {
        match int_value(&v) {
            Some(i) if i >= 0 => values.push((n, i)),
            _ => diags.push(
                Diag::error(v.span, "the members of a flag are positive whole numbers", "anggota flag adalah bilangan bulat positif")
                    .help("write `auto()`, `1`, `2`, `4` or combine earlier members: `RW = R | W`", "tulis `auto()`, `1`, `2`, `4`, atau gabungkan anggota sebelumnya: `RW = R | W`"),
            ),
        }
    }
    let mask = values.iter().fold(0, |a, v| a | v.1);
    let kind_of = |k: ExprKind| Expr { kind: k, span: at };
    // Another name for the same value counts only in `Perm["name"]`.
    let table = |again: bool| {
        let known = |i: usize| values[..i].iter().any(|v| v.1 == values[i].1);
        let pairs = (0..values.len()).filter(|i| again || !known(*i));
        kind_of(ExprKind::List(pairs.map(|i| kind_of(ExprKind::Tuple(vec![text(&values[i].0.name, at), int(values[i].1, at)]))).collect()))
    };
    let me = || param("self", None, at);
    let mine = || attr("self", &ident("value", at), at);
    let of = |f: &str, args: Vec<Expr>| match f.strip_prefix("Flag.") {
        Some(f) => call(attr("__Flag", &ident(f, at), at), args, at),
        None => call(name(f, at), args, at),
    };
    let special = |n: &str, ty: &str, e: Expr| method(n, vec![me()], Some(ty), vec![ret(e)], at);
    let marked = |mut f: Rc<FuncDef>, mark: &str| {
        if let Some(f) = Rc::get_mut(&mut f) {
            f.decorators.push(Decorator { expr: name(mark, at), span: at });
        }
        f
    };
    let make = |e: Expr| call(name(&class.name, at), vec![e], at);
    let class_name = || text(last(&class.name), at);
    let given = of("Flag.bits_of", vec![name("value", at), int(mask, at), kind_of(ExprKind::Bool(!kind.is_int)), class_name()]);
    let set = stmt(StmtKind::Assign { targets: vec![mine()], value: given }, at);
    let mut methods = own;
    let mut add = |f: Rc<FuncDef>| {
        if !methods.iter().any(|m| m.name.name == f.name.name) {
            methods.push(f);
        }
    };
    add(method("__init__", vec![me(), param("value", Some(named_type("int", at)), at)], None, vec![set], at));
    add(marked(special("name", "str", of("Flag.name_of", vec![mine(), table(false)])), "property"));
    let own_name = || attr("self", &ident("name", at), at);
    let shown = |repr: bool| of("Flag.text", vec![class_name(), own_name(), mine(), kind_of(ExprKind::Bool(repr))]);
    add(special("__str__", "str", if kind.shows_value { of("str", vec![mine()]) } else { shown(false) }));
    add(special("__repr__", "str", shown(true)));
    let ops = [("or", BinOp::BitOr), ("and", BinOp::BitAnd), ("xor", BinOp::BitXor)];
    for (n, op) in ops {
        let both = |b: Expr| make(kind_of(ExprKind::Binary(op, mine().into(), b.into())));
        let (ty, value) = match kind.is_int {
            true => (None, of("int", vec![name("other", at)])),
            false => (Some(named_type(&class.name, at)), attr("other", &ident("value", at), at)),
        };
        add(method(&format!("__{n}__"), vec![me(), param("other", ty, at)], Some(&class.name), vec![ret(both(value))], at));
        if kind.is_int {
            let other = param("other", Some(named_type("int", at)), at);
            add(method(&format!("__r{n}__"), vec![me(), other], Some(&class.name), vec![ret(both(name("other", at)))], at));
        }
    }
    let rest = kind_of(ExprKind::Unary(UnOp::BitNot, mine().into()));
    let rest = kind_of(ExprKind::Binary(BinOp::BitAnd, int(mask, at).into(), rest.into()));
    add(special("__invert__", &class.name, make(rest)));
    let both = kind_of(ExprKind::Binary(BinOp::BitAnd, mine().into(), attr("other", &ident("value", at), at).into()));
    let has = kind_of(ExprKind::Compare(both.into(), vec![(CmpOp::Eq, attr("other", &ident("value", at), at))]));
    add(method("__contains__", vec![me(), param("other", Some(named_type(&class.name, at)), at)], Some("bool"), vec![ret(has)], at));
    add(special("__bool__", "bool", kind_of(ExprKind::Compare(mine().into(), vec![(CmpOp::Ne, int(0, at))]))));
    add(special("__len__", "int", of("Flag.count", vec![mine()])));
    // `[Perm(b) for b in __Flag.singles(value, names)]`
    let parts = |value: Expr| {
        let clause = CompClause::For { target: name("b", at), iter: of("Flag.singles", vec![value, table(false)]) };
        kind_of(ExprKind::ListComp { elt: make(name("b", at)).into(), clauses: vec![clause] })
    };
    add(method("__iter__", vec![me()], None, vec![ret(of("iter", vec![parts(mine())]))], at));
    if kind.like_value {
        add(special("__plain__", "int", mine()));
        add(special("__int__", "int", mine()));
    }
    add(marked(method("__values__", vec![], None, vec![ret(parts(int(mask, at)))], at), "static"));
    let known = make(of("Flag.find", vec![name("value", at), table(true)]));
    add(marked(method("__named__", vec![param("value", Some(named_type("str", at)), at)], Some(&class.name), vec![ret(known)], at), "static"));
    let all = values.iter().map(|(n, _)| (Some(text(&n.name, at)), attr(&class.name, n, at))).collect();
    if !values.is_empty() {
        add(marked(method("__members__", vec![], None, vec![ret(kind_of(ExprKind::Dict(all)))], at), "static"));
    }
    ClassDef {
        fields: vec![FieldDef { name: ident("value", at), ty: Some(named_type("int", at)), default: None }],
        consts: values.iter().map(|(n, v)| (n.clone(), None, call(name(&class.name, n.span), vec![int(*v, n.span)], n.span))).collect(),
        name: class,
        generics: vec![],
        is_struct: true,
        base: None,
        more: vec![],
        unsaid: vec![],
        options: vec![],
        protocol: false,
        methods,
        decorators: vec![Decorator { expr: name("frozen", span), span }],
        doc,
        span,
    }
}
