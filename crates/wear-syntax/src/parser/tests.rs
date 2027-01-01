//! Checks the shape of the tree through a compact text form.

use super::*;
use crate::diag::Lang;

fn e(x: &Expr) -> String {
    let list = |xs: &[Expr]| xs.iter().map(e).collect::<Vec<_>>().join(" ");
    match &x.kind {
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Float(v) => format!("{v:?}"),
        ExprKind::Str(s) => format!("{s:?}"),
        ExprKind::FString(parts) => {
            let parts: Vec<_> = parts
                .iter()
                .map(|p| match p {
                    FPart::Lit(s) => format!("{s:?}"),
                    FPart::Expr { expr, spec: None } => e(expr),
                    FPart::Expr { expr, spec: Some(s) } => format!("{}:{s}", e(expr)),
                    FPart::Computed { expr, spec } => format!("{}:{}", e(expr), e(spec)),
                })
                .collect();
            format!("(f {})", parts.join(" "))
        }
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::None => "none".into(),
        ExprKind::Name(n) => n.to_string(),
        ExprKind::List(xs) => format!("[{}]", list(xs)),
        ExprKind::Tuple(xs) => format!("(tuple {})", list(xs)),
        ExprKind::Set(xs) => format!("(set {})", list(xs)),
        ExprKind::Dict(xs) => {
            let item = |(k, v): &(Option<Expr>, Expr)| match k {
                Some(k) => format!(" {}:{}", e(k), e(v)),
                None => format!(" **{}", e(v)),
            };
            format!("(dict{})", xs.iter().map(item).collect::<String>())
        }
        ExprKind::ListComp { elt, clauses } => format!("(listcomp {}{})", e(elt), comp(clauses)),
        ExprKind::SetComp { elt, clauses } => format!("(setcomp {}{})", e(elt), comp(clauses)),
        ExprKind::DictComp { key, value, clauses } => format!("(dictcomp {}:{}{})", e(key), e(value), comp(clauses)),
        ExprKind::Star(x) => format!("*{}", e(x)),
        ExprKind::Walrus { name, value } => format!("(:= {} {})", name.name, e(value)),
        ExprKind::GenExp { elt, clauses } => format!("(genexp {}{})", e(elt), comp(clauses)),
        ExprKind::Unary(op, x) => format!("({op:?} {})", e(x)),
        ExprKind::Binary(op, a, b) => format!("({op:?} {} {})", e(a), e(b)),
        ExprKind::Compare(a, rest) => {
            format!("(cmp {}{})", e(a), rest.iter().map(|(op, x)| format!(" {op:?} {}", e(x))).collect::<String>())
        }
        ExprKind::And(a, b) => format!("(and {} {})", e(a), e(b)),
        ExprKind::Or(a, b) => format!("(or {} {})", e(a), e(b)),
        ExprKind::Not(a) => format!("(not {})", e(a)),
        ExprKind::Cond { cond, then, other } => format!("(cond {} {} {})", e(cond), e(then), e(other)),
        ExprKind::Coalesce(a, b) => format!("(?? {} {})", e(a), e(b)),
        ExprKind::Unwrap(a) => format!("(! {})", e(a)),
        ExprKind::Call { callee, args } => {
            let args: String = args
                .iter()
                .map(|a| match &a.name {
                    Some(n) => format!(" {}={}", n.name, e(&a.value)),
                    None => format!(" {}", e(&a.value)),
                })
                .collect();
            format!("(call {}{args})", e(callee))
        }
        ExprKind::Attr { obj, name, optional } => format!("({} {} {})", if *optional { "?." } else { "." }, e(obj), name.name),
        ExprKind::Index { obj, index } => format!("(index {} {})", e(obj), e(index)),
        ExprKind::Slice { obj, lo, hi, step } => {
            let part = |p: &Option<Box<Expr>>| p.as_ref().map_or("_".to_string(), |x| e(x));
            format!("(slice {} {} {} {})", e(obj), part(lo), part(hi), part(step))
        }
        ExprKind::Lambda { params, body } => {
            let body = match body {
                LambdaBody::Expr(x) => e(x),
                LambdaBody::Block(b) => block(b),
            };
            format!("(lambda ({}) {body})", params.iter().map(param).collect::<Vec<_>>().join(" "))
        }
        ExprKind::Await(x) => format!("(await {})", e(x)),
        ExprKind::AsyncIter(x) => format!("(async {})", e(x)),
    }
}

fn comp(clauses: &[CompClause]) -> String {
    clauses
        .iter()
        .map(|c| match c {
            CompClause::For { target, iter } => format!(" for {} in {}", e(target), e(iter)),
            CompClause::If(c) => format!(" if {}", e(c)),
        })
        .collect()
}

fn param(p: &Param) -> String {
    let ty = p.ty.as_ref().map_or(String::new(), |t| format!(":{}", ty(t)));
    let default = p.default.as_ref().map_or(String::new(), |d| format!("={}", e(d)));
    let star = if p.star { "*" } else if p.rest { "**" } else { "" };
    let named = if p.named { "~" } else { "" };
    format!("{star}{named}{}{ty}{default}", p.name.name)
}

fn ty(t: &TypeExpr) -> String {
    let list = |ts: &[TypeExpr]| ts.iter().map(ty).collect::<Vec<_>>().join(",");
    match &t.kind {
        TypeExprKind::Name { path, args } => {
            let path: Vec<&str> = path.iter().map(|p| &*p.name).collect();
            let args = if args.is_empty() { String::new() } else { format!("[{}]", list(args)) };
            path.join(".") + &args
        }
        TypeExprKind::Optional(t) => format!("opt({})", ty(t)),
        TypeExprKind::Func { params, ret } => format!("fn({})->{}", list(params), ret.as_ref().map_or("_".into(), |r| ty(r))),
        TypeExprKind::Tuple(ts) => format!("({})", list(ts)),
        TypeExprKind::Weak(t) => format!("weak({})", ty(t)),
    }
}

fn pattern(p: &Pattern) -> String {
    let list = |ps: &[Pattern]| ps.iter().map(pattern).collect::<Vec<_>>().join(" ");
    match &p.kind {
        PatternKind::Wildcard => "_".into(),
        PatternKind::Name(n) => n.name.to_string(),
        PatternKind::Literal(x) => format!("={}", e(x)),
        PatternKind::Variant { path, args, .. } => {
            let path: Vec<&str> = path.iter().map(|p| &*p.name).collect();
            format!("{}{}", path.join("."), args.as_ref().map_or(String::new(), |a| format!("({})", list(a))))
        }
        PatternKind::Tuple(ps) => format!("(tuple {})", list(ps)),
        PatternKind::List(ps) => format!("[{}]", list(ps)),
        PatternKind::Field(n, p) => format!("{}={}", n.name, pattern(p)),
        PatternKind::Rest(n) => format!("*{}", n.as_ref().map_or("_", |n| &*n.name)),
        PatternKind::Dict(kvs) => {
            format!("(dict{})", kvs.iter().map(|(k, p)| format!(" {}:{}", e(k), pattern(p))).collect::<String>())
        }
        PatternKind::Or(ps) => format!("(or {})", list(ps)),
        PatternKind::As(p, n) => format!("(as {} {})", pattern(p), n.name),
    }
}

fn block(b: &[Stmt]) -> String {
    format!("{{{}}}", b.iter().map(s).collect::<Vec<_>>().join("; "))
}

fn func(f: &FuncDef) -> String {
    let generics: Vec<&str> = f.generics.iter().map(|g| &*g.name).collect();
    let generics = if generics.is_empty() { String::new() } else { format!("[{}]", generics.join(",")) };
    let ret = f.ret.as_ref().map_or(String::new(), |r| format!("->{}", ty(r)));
    let deco: String = f.decorators.iter().map(|d| format!("@{} ", e(&d.expr))).collect();
    let export = if f.export { "export " } else { "" };
    let export = if f.is_async { format!("{export}async ") } else { export.into() };
    let doc = f.doc.as_ref().map_or(String::new(), |d| format!(" doc={d:?}"));
    let cls = f.cls.as_ref().map(|c| format!("<{}>", c.name));
    let params = cls.into_iter().chain(f.params.iter().map(param)).collect::<Vec<_>>().join(" ");
    format!("({deco}{export}def {}{generics} ({params}){ret}{doc} {})", f.name.name, block(&f.body))
}

fn methods(m: &[Rc<FuncDef>]) -> String {
    m.iter().map(|f| format!(" {}", func(f))).collect()
}

fn s(st: &Stmt) -> String {
    let opt = |x: &Option<Expr>| x.as_ref().map_or(String::new(), |x| format!(" {}", e(x)));
    let other = |b: &Option<Block>| b.as_ref().map_or(String::new(), |b| format!(" else {}", block(b)));
    match &st.kind {
        StmtKind::Expr(x) => e(x),
        StmtKind::Decl { kind, target, ty: t, value } => {
            let t = t.as_ref().map_or(String::new(), |t| format!(":{}", ty(t)));
            format!("({} {}{t}{})", format!("{kind:?}").to_lowercase(), e(target), opt(value))
        }
        StmtKind::Assign { targets, value } => {
            format!("(= {} {})", targets.iter().map(e).collect::<Vec<_>>().join(" "), e(value))
        }
        StmtKind::AugAssign { op, target, value } => format!("({op:?}= {} {})", e(target), e(value)),
        StmtKind::If { branches, orelse } => {
            let b: String = branches.iter().map(|(c, b)| format!(" {} {}", e(c), block(b))).collect();
            format!("(if{b}{})", other(orelse))
        }
        StmtKind::While { cond, body, orelse } => format!("(while {} {}{})", e(cond), block(body), other(orelse)),
        StmtKind::For { target, iter, body, orelse } => {
            format!("(for {} {} {}{})", e(target), e(iter), block(body), other(orelse))
        }
        StmtKind::Match { subject, arms } => {
            let arms: String = arms
                .iter()
                .map(|a| {
                    let p = a.patterns.iter().map(pattern).collect::<Vec<_>>().join(" | ");
                    format!(" ({p}{} {})", a.guard.as_ref().map_or(String::new(), |g| format!(" if {}", e(g))), block(&a.body))
                })
                .collect();
            format!("(match {}{arms})", e(subject))
        }
        StmtKind::Return(x) => format!("(return{})", opt(x)),
        StmtKind::Yield(x) => format!("(yield{})", opt(x)),
        StmtKind::YieldFrom(x) => format!("(yieldfrom {})", e(x)),
        StmtKind::Break => "break".into(),
        StmtKind::Continue => "continue".into(),
        StmtKind::Pass => "pass".into(),
        StmtKind::Raise(x, from) => {
            format!("(raise{}{})", opt(x), from.as_ref().map_or(String::new(), |f| format!(" from {}", e(f))))
        }
        StmtKind::Try { body, handlers, orelse, finally } => {
            let h: String = handlers
                .iter()
                .map(|h| {
                    let types = h.types.iter().map(ty).collect::<Vec<_>>().join(",");
                    let name = h.name.as_ref().map_or(String::new(), |n| format!(" as {}", n.name));
                    format!(" (except {types}{name} {})", block(&h.body))
                })
                .collect();
            format!("(try {}{h}{}{})", block(body), other(orelse), finally.as_ref().map_or(String::new(), |f| format!(" finally {}", block(f))))
        }
        StmtKind::Del(x) => format!("(del {})", e(x)),
        StmtKind::Assert { cond, msg } => format!("(assert {}{})", e(cond), opt(msg)),
        StmtKind::Nonlocal(names) => format!("(nonlocal {})", names.iter().map(|n| &*n.name).collect::<Vec<_>>().join(" ")),
        StmtKind::Global(names) => format!("(global {})", names.iter().map(|n| &*n.name).collect::<Vec<_>>().join(" ")),
        StmtKind::Import(i) => {
            let path = |p: &[Ident]| p.iter().map(|n| n.name.to_string()).collect::<Vec<_>>().join(".");
            let alias = |a: &Option<Ident>| a.as_ref().map_or(String::new(), |a| format!(" as {}", a.name));
            match i {
                Import::Module { path: p, alias: a } => format!("(import {}{})", path(p), alias(a)),
                Import::File { path, .. } => format!("(import {path:?})"),
                Import::From { path: p, names } => {
                    let names: String = names.iter().map(|(n, a)| format!(" {}{}", n.name, alias(a))).collect();
                    format!("(from {}{})", path(p), if names.is_empty() { " *".into() } else { names })
                }
            }
        }
        StmtKind::Func(f) => func(f),
        StmtKind::Class(c) => {
            let field = |f: &FieldDef| {
                param(&Param { name: f.name.clone(), ty: f.ty.clone(), default: f.default.clone(), star: false, named: false, rest: false })
            };
            let fields: String = c.fields.iter().map(|f| format!(" {}", field(f))).collect();
            let consts: String = c
                .consts
                .iter()
                .map(|(n, t, v)| {
                    let p = Param { name: n.clone(), ty: t.clone(), default: Some(v.clone()), star: false, named: false, rest: false };
                    format!(" const {}", param(&p))
                })
                .collect();
            let base: String = c.bases().map(|b| format!("<{}>", ty(b))).collect();
            let generics: String = c.generics.iter().map(|g| format!("[{}]", g.name)).collect();
            let what = if c.is_struct { "struct" } else { "class" };
            format!("({what} {}{generics}{base}{fields}{consts}{})", c.name.name, methods(&c.methods))
        }
        StmtKind::Enum(d) => {
            let variants: String = d
                .variants
                .iter()
                .map(|v| {
                    let fields: Vec<String> = v
                        .fields
                        .iter()
                        .map(|(n, t)| format!("{}{}", n.as_ref().map_or(String::new(), |n| format!("{}:", n.name)), ty(t)))
                        .collect();
                    format!(" {}({})", v.name.name, fields.join(","))
                })
                .collect();
            format!("(enum {}{variants}{})", d.name.name, methods(&d.methods))
        }
        StmtKind::Extern(x) => {
            let params = x.params.iter().map(param).collect::<Vec<_>>().join(" ");
            let ret = x.ret.as_ref().map_or(String::new(), |r| format!("->{}", ty(r)));
            format!("(extern {} ({params}){ret} c={:?} js={:?})", x.name.name, x.c, x.js)
        }
        StmtKind::Extend(x) => format!("(extend {}{})", ty(&x.ty), methods(&x.methods)),
        StmtKind::TypeAlias { name, generics, ty: t } => {
            let generics: String = generics.iter().map(|g| format!("[{}]", g.name)).collect();
            format!("(type {}{generics} {})", name.name, ty(t))
        }
        StmtKind::Alias { name, target } => format!("(alias {} {})", name.name, target.name),
    }
}

fn parse(text: &str) -> (SourceMap, Block, Vec<Diag>) {
    let mut map = SourceMap::new();
    let (m, diags) = parse_snippet(&mut map, "test.wr", text);
    (map, m.body, diags)
}

/// Statements of a program without errors, joined by `; `.
fn ok(text: &str) -> String {
    let (map, body, diags) = parse(text);
    let errors: String = diags.iter().map(|d| d.render(&map, Lang::En, false)).collect();
    assert!(errors.is_empty(), "{text}\n{errors}");
    body.iter().map(s).collect::<Vec<_>>().join("; ")
}

/// Messages with their lines.
fn bad(text: &str) -> Vec<String> {
    let (map, _, diags) = parse(text);
    diags.iter().map(|d| format!("{}: {}", map.line_col(d.span.file, d.span.lo).0, d.msg.en)).collect()
}

macro_rules! same {
    ($($text:expr => $tree:expr,)*) => { $( assert_eq!(ok($text), $tree, "source: {}", $text); )* };
}
macro_rules! fails {
    ($($text:expr => [$($msg:expr),*],)*) => { $(
        let found = bad($text);
        let wanted: &[&str] = &[$($msg),*];
        assert!(
            found.len() == wanted.len() && found.iter().zip(wanted).all(|(f, w)| f.contains(w)),
            "source: {}\nfound: {found:#?}\nwanted: {wanted:#?}", $text
        );
    )* };
}

#[test]
fn precedence() {
    same! {
        "1 + 2 * 3" => "(Add 1 (Mul 2 3))",
        "(1 + 2) * 3" => "(Mul (Add 1 2) 3)",
        "a - b - c" => "(Sub (Sub a b) c)",
        "-2 ** 2" => "(Neg (Pow 2 2))",
        "2 ** -1" => "(Pow 2 (Neg 1))",
        "2 ** 3 ** 2" => "(Pow 2 (Pow 3 2))",
        "a div b % c / d" => "(Div (Mod (FloorDiv a b) c) d)",
        "a // b * c // 2" => "(FloorDiv (Mul (FloorDiv a b) c) 2)",
        "a | b ^ c & d << 1 + 2" => "(BitOr a (BitXor b (BitAnd c (Shl d (Add 1 2)))))",
        "a or b and not c == d" => "(or a (and b (not (cmp c Eq d))))",
        "a || b && !c" => "(or a (and b (not c)))",
        "!a == b" => "(not (cmp a Eq b))",
        "a == !b" => "(cmp a Eq (not b))",
        "a ?? b ?? c or d" => "(?? a (?? b (or c d)))",
        "a if b else c if d else e" => "(cond b a (cond d c e))",
        "1 < x <= 3" => "(cmp 1 Lt x Le 3)",
        "x not in xs and y is not none" => "(and (cmp x NotIn xs) (cmp y IsNot none))",
        "x adalah bukan kosong" => "(cmp x IsNot none)",
        "x bukan kosong dan y" => "(and (cmp x IsNot none) y)",
        "x bukan dalam y" => "(cmp x NotIn y)",
        "x bukan kosong dan bukan y" => "(and (cmp x IsNot none) (not y))",
        "~a + +b" => "(Add (BitNot a) (Pos b))",
        "- -x" => "(Neg (Neg x))",
        "a--b" => "(Sub a (Neg b))",
        "x!.y![0]!" => "(! (index (! (. (! x) y)) 0))",
        "x != y" => "(cmp x Ne y)",
        "x! != y" => "(cmp (! x) Ne y)",
        "a?.b.c(1)" => "(call (. (?. a b) c) 1)",
        "-x.y" => "(Neg (. x y))",
        "not x in y" => "(not (cmp x In y))",
    }
}

#[test]
fn literals_and_collections() {
    same! {
        "42; 1_000; 0xFF; 0b101; 0o17; 3.14; .5; 1e3; 2.5e-3" => "42; 1000; 255; 5; 15; 3.14; 0.5; 1000.0; 0.0025",
        "18446744073709551615" => "18446744073709551615",
        "5.abs()" => "(call (. 5 abs))",
        "true, True, benar, none, None, null, kosong" => "(tuple true true true none none none none)",
        "[]; [1, 2,]; (1,); (1, 2); {}; {1, 2}; {'a': 1, 'b': 2,}" =>
            "[]; [1 2]; (tuple 1); (tuple 1 2); (dict); (set 1 2); (dict \"a\":1 \"b\":2)",
        "'a' \"b\"" => "\"ab\"",
        "('a'\n 'b')" => "\"ab\"",
        r#"'\x41\u00e9\u{1F600}\n\\'"# => "\"Aé😀\\n\\\\\"",
        r#"r'\d\'x'"# => "\"\\\\d\\\\'x\"",
    }
}

#[test]
fn triple_quotes() {
    same! {
        "x = \"\"\"a\n  \"b\"\n\"\"\"" => "(= x \"a\\n  \\\"b\\\"\\n\")",
        "x = \"\"\"a\\\n  b\"\"\"" => "(= x \"a  b\")",
        "x = 'a\\\nb'" => "(= x \"ab\")",
        "x = '''a\r\nb'''" => "(= x \"a\\nb\")",
        "''''''" => "\"\"",
    }
}

#[test]
fn f_strings() {
    same! {
        "f'a{x}b{y:>10}'" => "(f \"a\" x \"b\" y:>10)",
        "f'{{{x}}}'" => "(f \"{\" x \"}\")",
        // `{x=}` shows a text with its quotes, `{x=!s}` and `{x=:>5}` do not.
        "f'{x=}{ y + 1 = :.2f}'" => "(f \"x=\" (call repr x) \" y + 1 = \" (Add y 1):.2f)",
        "f'{x=!s}{x=:>5}'" => "(f \"x=\" (call str x) \"x=\" x:>5)",
        "f\"{d[\"a\"]} {'b'} {f'{1}'}\"" => "(f (index d \"a\") \" \" \"b\" \" \" (f 1))",
        "f'{ {1: 2}[1] }'" => "(f (index (dict 1:2) 1))",
        "f'{(lambda x: x)(1):x}'" => "(f (call (lambda (x) x) 1):x)",
        "f'{a[1:2]}{x:%Y:%m}'" => "(f (slice a 1 2 _) x:%Y:%m)",
        "f'{x!}{a if b else c}{a != b}'" => "(f (! x) (cond b a c) (cmp a Ne b))",
        "'a' f'{x}' 'b'" => "(f \"a\" x \"b\")",
        "rf'\\n{x}'" => "(f \"\\\\n\" x)",
        "f''" => "(f )",
        "f'{x:=^9}'" => "(f x:=^9)",
        "f'''{\nx\n}'''" => "(f x)",
        "f'{a, b}'" => "(f (tuple a b))",
    }
    let (map, body, _) = parse("print(f'ab {x + yy}')");
    let StmtKind::Expr(Expr { kind: ExprKind::Call { args, .. }, .. }) = &body[0].kind else { panic!() };
    let ExprKind::FString(parts) = &args[0].value.kind else { panic!() };
    let FPart::Expr { expr, .. } = &parts[1] else { panic!() };
    let text = &map.file(expr.span.file).text;
    assert_eq!(&text[expr.span.lo as usize..expr.span.hi as usize], "x + yy");
}

#[test]
fn postfix_and_lambdas() {
    same! {
        "f(1, b=2,)(x)[0]" => "(index (call (call f 1 b=2) x) 0)",
        "x[1:2]; x[:]; x[::2]; x[-1:]; x[a, b]" =>
            "(slice x 1 2 _); (slice x _ _ _); (slice x _ _ 2); (slice x (Neg 1) _ _); (index x (tuple a b))",
        "lambda: 1; lambda x, y=2: x" => "(lambda () 1); (lambda (x y=2) x)",
        "x => x + 1" => "(lambda (x) (Add x 1))",
        "() => 1; (a, b: int = 1) => a" => "(lambda () 1); (lambda (a b:int=1) a)",
        "f(x => { return x }, 2)" => "(call f (lambda (x) {(return x)}) 2)",
        "g = () => {}" => "(= g (lambda () {}))",
        "f = x => {'a': 1}" => "(= f (lambda (x) (dict \"a\":1)))",
        "f = x => y => x + y" => "(= f (lambda (x) (lambda (y) (Add x y))))",
        "f(() => {\n  a = 1\n  jika a { cetak a }\n  for i in b:\n    c(i)\n}, k=1)" =>
            "(call f (lambda () {(= a 1); (if a {(call print a)}); (for i b {(call c i)})}) k=1)",
        "[x * 2 for x in xs if x if y for y in x]" => "(listcomp (Mul x 2) for x in xs if x if y for y in x)",
        "{x for x in xs}; {k: v for k, v in d.items()}" =>
            "(setcomp x for x in xs); (dictcomp k:v for (tuple k v) in (call (. d items)))",
        "sum(x for x in xs)" => "(call sum (genexp x for x in xs))",
        "e.type.match.class" => "(. (. (. e type) match) class)",
    }
}

#[test]
fn print_statement() {
    same! {
        "cetak" => "(call print)",
        "print\ncetak;print" => "(call print); (call print); (call print)",
        "cetak a, b" => "(call print a b)",
        "print(a, sep='-')" => "(call print a sep=\"-\")",
        "cetak(1)" => "(call print 1)",
        "cetak (a + b) + 'x'" => "(call print (Add (Add a b) \"x\"))",
        "cetak (a + b)" => "(call print (Add a b))",
        "cetak (a, b), c" => "(call print (tuple a b) c)",
        "print -x" => "(call print (Neg x))",
        "print [1, 2]" => "(call print [1 2])",
        "print not a, {1: 2}" => "(call print (not a) (dict 1:2))",
        "if a: print b" => "(if a {(call print b)})",
        "if a { cetak }" => "(if a {(call print)})",
        "cetak a,\n  b" => "(call print a b)",
        "print = 5; cetak = print" => "(= print 5); (= cetak print)",
        "x = print" => "(= x print)",
        "xs.map(cetak)" => "(call (. xs map) print)",
        "def cetak(x): pass\ncetak(1)" => "(def cetak (x) {pass}); (call cetak 1)",
        "print(1).x" => "(call print (. 1 x))",
    }
}

#[test]
fn blocks() {
    let want = "(if a {b} c {d} else {e}); f";
    same! {
        "if a:\n  b\nelif c:\n  d\nelse:\n  e\nf" => want,
        "if a { b } elif c { d } else { e }\nf" => want,
        "jika (a) {\nb\n}\nlainnya jika (c)\n{\nd\n}\nlainnya {\ne\n}\nf" => want,
        "if a: b\nelse if c: d\nelse: e\nf" => want,
        "if a { b }\nelif c:\n    d\nelse { e } f" => want,
        "if (a) { b; } else if (c) { d; } else { e; };;f;" => want,
        "if a:\n\n  # c\n    # c\n  b\n# c\n\nelif c: # c\n  d\nelse:\n  e\n  # c\nf # c" => want,
        "if a:\n\tif b:\n\t    c\n\telse:\n\t    d\ne" => "(if a {(if b {c} else {d})}); e",
        "if a:\n  if b:\n    c\nelse:\n  d" => "(if a {(if b {c})} else {d})",
        "while a { if b: c\n else: d }" => "(while a {(if b {c} else {d})})",
        "while a:\n  b; c\nd" => "(while a {b; c}); d",
        "if a: b; c\nd" => "(if a {b; c}); d",
        "for (x in xs) { a }" => "(for x xs {a})",
        "for i, (a, b) in xs: c" => "(for (tuple i (tuple a b)) xs {c})",
        "for (a, b) in xs: c" => "(for (tuple a b) xs {c})",
        "for x in 1, 2: a" => "(for x (tuple 1 2) {a})",
        "for x in {1, 2} { a }" => "(for x (set 1 2) {a})",
        "if {1: 2} == d { a }" => "(if (cmp (dict 1:2) Eq d) {a})",
        "if a {}" => "(if a {})",
        "if a:\n  b\n  ;c\n;d" => "(if a {b; c}); d",
    }
}

#[test]
fn with_blocks() {
    // What becomes of `__enter__`, `__exit__` and `close` is tested by running programs.
    let same = |a: &str, b: &str| assert_eq!(ok(a), ok(b), "{a}");
    let block = "with open(p) as f:\n  g(f)\nh";
    same(block, "with open(p) as f { g(f) }\nh");
    same(block, "dengan open(p) sebagai f:\n  g(f)\nh");
    same("with a as x, b as y: c", "with (a as x, b as y):\n  c");
    same("with a as x: c", "with (a as x,): c");
    for part in ["(= f ", "(call open p)", "{(call g f)}", "__enter", "__exit", "(. f close)"] {
        assert!(ok(block).contains(part), "{part}: {}", ok(block));
    }
    same! {
        // Still ordinary names.
        "with = 1; dengan = with" => "(= with 1); (= dengan with)",
        "with(1)" => "(call with 1)",
        "nonlocal a, b" => "(nonlocal a b)",
        "nonlocal = 2" => "(= nonlocal 2)",
    }
}

#[test]
fn line_continuation() {
    same! {
        "x = 1 +\n  2\ny" => "(= x (Add 1 2)); y",
        "x = a and\n b or\n c" => "(= x (or (and a b) c))",
        "x = a \\\n + b" => "(= x (Add a b))",
        "x = a\n  .b()\n  ?.c\ny" => "(= x (?. (call (. a b)) c)); y",
        "f(\n  1,\n  2\n)\n(g)" => "(call f 1 2); g",
        "x = [\n1\n,\n2\n]" => "(= x [1 2])",
        "x\n-1" => "x; (Neg 1)",
        "x\n(1)" => "x; 1",
        "x\n[1]" => "x; [1]",
        "x = 'a'\n'b'" => "(= x \"a\"); \"b\"",
        "" => "",
        "# only a comment" => "",
        "\n\n  # c\n" => "",
        "/* a\n b */ x" => "x",
        "\u{feff}x\r\nif a:\r\n\tb\r\ny" => "x; (if a {b}); y",
        "x /* a */ + /* b\n */ 1" => "(Add x 1)",
        "if a:\n  /* b\n  c */ x\n  y\n/* d */ z" => "(if a {x; y}); z",
        "import a,\n  b" => "(import a); (import b)",
        "from m import a,\n  b" => "(from m a b)",
        "global a,\n  b" => "(global a b)",
    }
}

#[test]
fn assignments() {
    same! {
        "a = b = 0" => "(= a b 0)",
        "a, b = b, a" => "(= (tuple a b) (tuple b a))",
        "(x, y), z = t" => "(= (tuple (tuple x y) z) t)",
        "[a, b] = xs" => "(= [a b] xs)",
        "a.b[1] = 2" => "(= (index (. a b) 1) 2)",
        "a += 1; a **= 2; a <<= 3; a div= 4" => "(Add= a 1); (Pow= a 2); (Shl= a 3); (FloorDiv= a 4)",
        "a //= 4" => "(FloorDiv= a 4)",
        "var x = 1; let y: int = 2; ubah z: int?" => "(var x 1); (var y:int 2); (var z:opt(int))",
        "var a, b = 1, 2; const (c, d) = t" => "(var (tuple a b) (tuple 1 2)); (const (tuple c d) t)",
        "x: int = 1; x: list[str]" => "(bare x:int 1); (bare x:list[str])",
        "a.b: dict[str, int] = {}" => "(bare (. a b):dict[str,int] (dict))",
        "global a, b; del d[k], xs[0]" => "(global a b); (del (index d k)); (del (index xs 0))",
        "assert a, 'b'" => "(assert a \"b\")",
        "alias cetak = print" => "(alias cetak print)",
    }
}

#[test]
fn types() {
    same! {
        "x: fn(int, str) -> bool? = f" => "(bare x:fn(int,str)->opt(bool) f)",
        "x: (fn() -> int)? = f" => "(bare x:opt(fn()->int) f)",
        "x: fn(int) = f" => "(bare x:fn(int)->_ f)",
        "x: (int, str?) = t" => "(bare x:(int,opt(str)) t)",
        "x: (int,) = t" => "(bare x:(int) t)",
        "x: (int) = t" => "(bare x:int t)",
        "x: T?? = none" => "(bare x:opt(T) none)",
        "x: weak Node? = none" => "(bare x:opt(weak(Node)) none)",
        "x: game.Color = c" => "(bare x:game.Color c)",
        "type Grid[T] = list[list[T]]" => "(type Grid[T] list[list[T]])",
        "tipe Nama = teks" => "(type Nama teks)",
        "def f() -> none: pass" => "(def f ()->none {pass})",
        "x: weak = 1" => "(bare x:weak 1)",
    }
}

#[test]
fn functions() {
    same! {
        "def f[T, U](a: list[T], b=1, c: int = 2) -> T:\n  return a" =>
            "(def f[T,U] (a:list[T] b=1 c:int=2)->T {(return a)})",
        "fungsi f(a: int, b: str) {\n kembalikan a\n}" => "(def f (a:int b:str) {(return a)})",
        "def f(): \"\"\"doc\n   more\n     x\n   \"\"\"" => "(def f () doc=\"doc\\nmore\\n  x\" {})",
        "export def f(a: int) -> int: return a" => "(export def f (a:int)->int {(return a)})",
        "@static\n@fast\ndef f(): pass" => "(@static @fast def f () {pass})",
        "def f(\n  a,\n  b,\n) {\n}" => "(def f (a b) {})",
        "def f():\n  def g(): return 1\n  return g" => "(def f () {(def g () {(return 1)}); (return g)})",
        "def f(): return\ndef g(): return 1, 2" => "(def f () {(return)}); (def g () {(return (tuple 1 2))})",
        "fungsi f() { kembali }" => "(def f () {(return)})",
        "var value = 1\nfungsi value(x) { }" => "(var value 1); (def value (x) {})",
    }
}

#[test]
fn classes() {
    same! {
        "class A:\n  \"\"\"Doc\"\"\"\n  x: int\n  y = 1; z: str = 'a'\n  const M: int = 3\n  tetap N = 4\n  def f(self): return self.x" =>
            "(class A x:int y=1 z:str=\"a\" const M:int=3 const N=4 (def f (self) {(return (. self x))}))",
        "class A(B[int]): pass" => "(class A<B[int]>)",
        "class A(): ..." => "(class A)",
        "class S[T] { }" => "(class S[T])",
        "struct V { x: float; y: float = 0\n fungsi f(diri) { diri.x = 1 } }" =>
            "(struct V x:float y:float=0 (def f (self) {(= (. self x) 1)}))",
        "class A:\n  @static\n  def make(): return A()\n\n  type: int = 1\n  match = 2" =>
            "(class A type:int=1 match=2 (@static def make () {(return (call A))}))",
        "kelas A { fungsi f(diri, g) { g(() => { diri.x = diri.y }) } }" =>
            "(class A (def f (self g) {(call g (lambda () {(= (. self x) (. self y))}))}))",
        "enum E: A(r: float), B(int, str), C" => "(enum E A(r:float) B(int,str) C())",
        "pilihan E {\n  A(r: float)\n  B, C\n  def f(self): pass\n}" => "(enum E A(r:float) B() C() (def f (self) {pass}))",
        "extend list[T]:\n  def f(self): pass" => "(extend list[T] (def f (self) {pass}))",
    }
}

#[test]
fn foreign_functions() {
    same! {
        "extern c def puts(s: str) -> i32" => "(extern puts (s:str)->i32 c=Some(\"puts\") js=None)",
        "extern c def r(x: float) -> float = 'cbrt'" => "(extern r (x:float)->float c=Some(\"cbrt\") js=None)",
        "extern js def alert(s: str)" => "(extern alert (s:str) c=None js=Some(\"globalThis.alert\"))",
        "extern def b(f: float):\n  c \"b\"\n  js \"(f) => f\"" => "(extern b (f:float) c=Some(\"b\") js=Some(\"(f) => f\"))",
        "luar fungsi b() { js \"x\" }" => "(extern b () c=None js=Some(\"x\"))",
    }
}

#[test]
fn matching() {
    same! {
        "match x:\n  case 0: a\n  case 1 | -2: b\n  case 'a' | none | true: c\n  case _: d" =>
            "(match x (=0 {a}) (=1 | =(Neg 2) {b}) (=\"a\" | =none | =true {c}) (_ {d}))",
        "match x { case Circle(r) if r > 1 { a } case S.Rect(w, _) { b } case (a, (b, c)) { c } case Empty { d } }" =>
            "(match x (Circle(r) if (cmp r Gt 1) {a}) (S.Rect(w _) {b}) ((tuple a (tuple b c)) {c}) (Empty {d}))",
        "cocokkan (x) {\n  kasus 1 {\n a\n }\n  kasus Dog(d):\n    b\n}" => "(match x (=1 {a}) (Dog(d) {b}))",
        "match a, b:\n  case (1, 2): c" => "(match (tuple a b) ((tuple =1 =2) {c}))",
        "match -x:\n  case 1: c" => "(match (Neg x) (=1 {c}))",
    }
}

#[test]
fn errors_and_imports() {
    same! {
        "try:\n  a\nexcept V as e:\n  b\nexcept (A, B) as e:\n  c\nexcept A, m.B: d\nexcept: raise\nfinally:\n  f" =>
            "(try {a} (except V as e {b}) (except A,B as e {c}) (except A,m.B {d}) (except  {(raise)}) finally {f})",
        "coba { a } tangkap { b }" => "(try {a} (except  {b}))",
        "try { a } catch (E as e) { b }" => "(try {a} (except E as e {b}))",
        "raise ValueError('x'); throw 'y'" => "(raise (call ValueError \"x\")); (raise \"y\")",
        "import a.b as c, d; impor 'x.wr'" => "(import a.b as c); (import d); (import \"x.wr\")",
        "from a.b import c as d, e; from m import *; dari m impor (\n a,\n b,\n)" => "(from a.b c as d e); (from m *); (from m a b)",
    }
}

#[test]
fn soft_keywords_are_names() {
    same! {
        "match = 1; type = 2; case = 3" => "(= match 1); (= type 2); (= case 3)",
        "match(x); type(x); extend(x); del (d[1])" => "(call match x); (call type x); (call extend x); (del (index d 1))",
        "fungsi hapus(x) { }\nhapus(3)" => "(def hapus (x) {}); (call hapus 3)",
        "f(type=1, dari=2)" => "(call f type=1 dari=2)",
        "dalam = 1; untuk_x = dalam + dari" => "(= dalam 1); (= untuk_x (Add dalam dari))",
        "for dalam dalam dalam: pass" => "(for dalam dalam {pass})",
        "div = 3; x = div div div" => "(= div 3); (= x (FloorDiv div div))",
        "tetap = 1; pilihan = 2; lanjut = 3; ubah += 4" => "(= tetap 1); (= pilihan 2); (= lanjut 3); (Add= ubah 4)",
        "self = 1; diri = 2" => "(= self 1); (= diri 2)",
        "fn = 1; weak = fn; export = 2; global = 3" => "(= fn 1); (= weak fn); (= export 2); (= global 3)",
        "def f(fn, type): return fn(type)" => "(def f (fn type) {(return (call fn type))})",
        "var = 1; let = var; var += let; f(var, let=var)" => "(= var 1); (= let var); (Add= var let); (call f var let=var)",
        "def diff(x, var): return x.diff(var)" => "(def diff (x var) {(return (call (. x diff) var))})",
        "def catch(throw): throw(1)" => "(def catch (throw) {(call throw 1)})",
        "def f(throw): throw(1)\nthrow(1)" => "(def f (throw) {(call throw 1)}); (raise 1)",
        "#lang nl\nfunctie f(stop, xs) { voor x in xs { stop } }" => "(def f (stop xs) {(for x xs {break})})",
        "alias = 1; c = 2; js = 3" => "(= alias 1); (= c 2); (= js 3)",
        "return_ = 1" => "(= return_ 1)",
        "match.x; type.y" => "(. match x); (. type y)",
        "async def f(): await g()" => "(async def f () {(await (call g))})",
        "asinkron fungsi f():\n  x = tunggu g() + tunggu h().y ** 2\n  kembalikan bukan tunggu x" =>
            "(async def f () {(= x (Add (await (call g)) (Pow (await (. (call h) y)) 2))); (return (not (await x)))})",
        "async def f():\n  async for a, b in g():\n    c\n  else:\n    d" => "(async def f () {(for (tuple a b) (async (call g)) {c} else {d})})",
        "async def f(): return [x async for x in y if await x]" => "(async def f () {(return (listcomp x for x in (async y) if (await x)))})",
        "class A:\n  @b\n  async def f(self): await (g)" => "(class A (@b async def f (self) {(await g)}))",
        "@b\nasync def f(): await [1]" => "(@b async def f () {(await [1])})",
        "async def f(): print(f\"{await g(1)}\")" => "(async def f () {(call print (f (await (call g 1))))})",
        "async = 1; await = async + 1; await.x; f(async=2)" =>
            "(= async 1); (= await (Add async 1)); (. await x); (call f async=2)",
        "def tunggu(x): pass\nasync def f(): tunggu(1); tunggu g()" => "(def tunggu (x) {pass}); (async def f () {(call tunggu 1); (await (call g))})",
        "def f(): tunggu = 1; tunggu += 1; asinkron.x" => "(def f () {(= tunggu 1); (Add= tunggu 1); (. asinkron x)})",
        "yield = 1; hasilkan = yield + 1; yield.x; f(yield=2)" => "(= yield 1); (= hasilkan (Add yield 1)); (. yield x); (call f yield=2)",
        "def f():\n  yield[0] = 1; hasilkan[i] += 2" => "(def f () {(= (index yield 0) 1); (Add= (index hasilkan i) 2)})",
        "fungsi hasilkan(x) { hasilkan(x) }\nhasilkan(3)" => "(def hasilkan (x) {(call hasilkan x)}); (call hasilkan 3)",
    }
}

#[test]
fn generators() {
    same! {
        "def f():\n  yield\n  yield 1\n  yield a, b\n  yield (a)\n  yield [1]\n  yield -x; yield not y" =>
            "(def f () {(yield); (yield 1); (yield (tuple a b)); (yield a); (yield [1]); (yield (Neg x)); (yield (not y))})",
        "fungsi f(xs) { hasilkan dari xs; hasilkan dari; hasilkan 1 }" => "(def f (xs) {(yieldfrom xs); (yield dari); (yield 1)})",
        "def f(): yield from g(1)" => "(def f () {(yieldfrom (call g 1))})",
        "g = (x + 1 for x in xs if x)" => "(= g (genexp (Add x 1) for x in xs if x))",
        "f(1, x for x in xs)" => "(call f 1 (genexp x for x in xs))",
        "#lang de\nfunktion f():\n  liefern von xs" => "(def f () {(yieldfrom xs)})",
    }
}

#[test]
fn other_dialects() {
    same! {
        "#lang es\nfunción f(x):\n  si x y no x:\n    devolver longitud(x)\nimprimir f([1]), y\npara y en rango(3): pasar" =>
            "(def f (x) {(if (and x (not x)) {(return (call len x))})}); (call print (call f [1]) y); (for y (call range 3) {pass})",
        "# bahasa: de\nwenn a oder b:\n  ausgeben 'x'\nsonst:\n  x: ganzzahl = länge(a)" =>
            "(if (or a b) {(call print \"x\")} else {(bare x:int (call len a))})",
        "#lang ja\nもし x > 1:\n  表示 x\n違えば:\n  返り = 長さ(x)" => "(if (cmp x Gt 1) {(call print x)} else {(= 返り (call len x))})",
        // A name that the file defines itself is not a library name, wherever it stands.
        "#lang es\nimprimir(suma)\nsuma = 0\ndef f(lista): return lista + entero(1)\nlista(3)" =>
            "(call print suma); (= suma 0); (def f (lista) {(return (Add lista (call int 1)))}); (call list 3)",
        // Indonesian words are free in other dialects.
        "#lang en\nuntuk = 1; jika = 2" => "(= untuk 1); (= jika 2)",
    }
    assert_eq!(bad("#lang xx\nx"), ["1: there is no dialect `xx`"]);
    let mut map = SourceMap::new();
    let file = map.add("a.wr", "si a: b");
    let opts = ParseOptions { dialect: Some("es".into()), ..Default::default() };
    assert!(parse_module(&map, file, &opts).1.is_empty());
    assert!(!parse_module(&map, file, &ParseOptions::default()).1.is_empty());
}

#[test]
fn messages() {
    fails! {
        "if x > 0\n  y\nz = = 1" => ["1: expected `:` or `{` after the `if` line", "3: expected an expression, found `=`"],
        "if x = 1: y" => ["1: `=` assigns a value"],
        "while (a = b) { c }" => ["1: `=` assigns a value"],
        "f(1, 2\ndef g(): pass\ng(" => ["1: this `(` is never closed", "3: this `(` is never closed"],
        "print('abc)\ny = = 1" => ["1: this string is never closed", "2: expected an expression"],
        "xs = [1, 2, 3)\nd = {'a': 1]\ny = = 1" => ["1: this `[` is never closed", "2: this `{` is never closed", "3: expected an expression"],
        "xs = [\n  f(1)),\n  2,\n]\nys = [3), 4]" => ["2: `)` closes nothing", "5: `)` closes nothing"],
        "xs = [1, 2))" => ["1: this `[` is never closed", "1: `)` closes nothing"],
        "try: pass\nexcept ValueError, e: print(e)" => ["2: `e` stands where the type of the error is expected"],
        "try: pass\nexcept (ValueError, KeyError), e: print(e)" => ["2: `e` stands where the type of the error is expected"],
        "print >>f, 'a'" => ["1: `print >>file, x` is Python 2"],
        "x = 1.2.3" => ["1: a number has only one `.`"],
        "def f():\n        a = 1\n\tb = 2\n        return a\nx\n  y" => ["3: this line does not line up", "6: unexpected indentation"],
        "x = 'abc\ny = = 1" => ["1: this string is never closed", "2: expected an expression"],
        "if a:\n    b\n  c" => ["3: this line does not line up"],
        "a\n  b\nc" => ["2: unexpected indentation"],
        "if a:\nb" => ["2: expected an indented block"],
        "if a {\n  if b:\n    c\n  else:\n    }" => ["5: expected an indented block"],
        "x++; ++y" => ["1: WeaR has no `++`", "1: WeaR has no `++`"],
        "if a: b\nelseif c: d\nelsif e: f" => ["2: `elseif` is not a keyword", "3: `elsif` is not a keyword"],
        "whlie a:\n  break" => ["1: unknown keyword `whlie`, did you mean `while`?"],
        "jika a { b } lainya { c }" => ["1: unknown keyword `lainya`, did you mean `lainnya`?"],
        "fungsii f(a) {\n kembalikan a\n}" => ["1: unknown keyword `fungsii`, did you mean `fungsi`?"],
        "cetka 'a'" => ["1: unknown statement `cetka`, did you mean `cetak`?"],
        "a === b; a !== b" => ["1: WeaR has no `===`", "1: WeaR has no `!==`"],
        "x = 1 y = 2" => ["1: expected the end of the statement, found `y`"],
        "x = a ? b : c" => ["1: there is no `? :` operator"],
        "return 1; break" => ["1: `return` outside a function", "1: `break` outside a loop"],
        "while a:\n  f = () => { break }" => ["2: `break` outside a loop"],
        "raise" => ["1: `raise` without a value"],
        "f() = 1; 1 = x; x?.y = 1" =>
            ["1: cannot assign to the result of a call", "1: cannot assign to a literal", "1: cannot assign to `?.`"],
        "def f(a, a): pass" => ["1: the parameter `a` appears twice"],
        "f(a=1, 2)" => ["1: positional arguments must come before named ones"],
        "class A:\n  x: int\n  x = 1" => ["3: the field `x` is defined twice"],
        "enum E: A, A" => ["1: the variant `A` is defined twice"],
        "try: a" => ["1: `try` needs `except` or `finally`"],
        "f\"{a\"" => ["1: this `{` in the f-string is never closed"],
        "f'{a b}'\nx = = 1" => ["1: expected the end of the expression, found `b`", "2: expected an expression"],
        "/* a" => ["1: this comment is never closed"],
        "// a\nx = 1 // 2" => ["2: `//` starts a comment"],
        "x = 1 // the number 2" => [],
        "x = 1 // apples" => ["1: `//` divides here"],
        "1.; 012; 1x; 99999999999999999999" =>
            ["1: `1.` is not a complete number", "1: a whole number cannot start with 0", "1: `1x` is neither", "1: this number is too large"],
        "if a:\n  b\n  else:\n    return 5" => ["3: `else` without a matching `if`", "4: `return` outside a function"],
        "x = \u{201c}abc\u{201d}\ny = 1\u{ff0c} 2" => ["1: `\u{201c}` cannot be used", "2: `\u{ff0c}` is not `,`"],
        "class A:\n  def f(self): pass\n  def f(self): pass" => ["3: the method `f` is defined twice"],
        "if a: if b: c" => ["1: `if` cannot follow `:` on the same line"],
        "if a: b else: c" => ["1: `else` must start a new line"],
        "if a: { b }\nif a: {\n  b\n}" => ["1: a block starts with `:` or with `{`", "2: a block starts with `:` or with `{`"],
        "x = 'it's'\ny = = 1" => ["1: this quotation mark ends the string", "2: expected an expression"],
        "x = await f(await y)" => ["1: `await` works only inside `async def`", "1: `await` works only inside `async def`"],
        "f(await y)\nx = yield 5" => ["1: `await` works only inside `async def`", "2: `yield` outside a function"],
        "async for x in xs: y\nasync with a: b\nz = [x async for x in xs]" =>
            ["1: `async for` works only inside", "2: `async with` works only inside", "3: `async for` works only inside"],
        "async def f():\n  g = lambda: await h()" => ["2: `await` works only inside `async def`"],
        "async def f():\n  def g():\n    await (h())" => ["3: `await` works only inside `async def`"],
        "export async def f(): pass" => ["1: an exported function cannot be `async`"],
        "f(x -> x); g(|x| x)" => ["1: functions inside an expression are written with `=>`", "1: functions inside an expression are written with `=>`"],
        "a not b\nif x not none: y" => ["1: `not` cannot stand between two values", "2: `not` cannot stand between two values"],
        "print x y" => ["1: expected the end of the statement, found `y`"],
        "jika x maka\n  y\nwhile x do:\n  y" => ["1: `maka` is not needed", "3: `do` is not needed"],
        "x = a.b.\ny = 1" => ["1: expected a name after `.`"],
        "class A { public x: int }\nclass B { init(x) { } }" => ["1: `public` does not exist", "2: methods are defined with `def`"],
        "struct P(x: int, y: int)\nx = = 1" => ["1: fields are defined in the body", "2: expected an expression"],
        "def f(x int, int y): pass" => ["1: a parameter is written `name: type`"],
        "for in xs: y" => ["1: expected a loop variable"],
        "match x:\n  1: a\n  case 2: b" => ["2: expected `case`"],
    }
}

#[test]
fn errors_do_not_hide_the_rest() {
    let (_, body, diags) = parse("a = (1 + ) * 2\nif x > :\n  b = = 1\n  c\ndef f(1):\n  return 2\nclass:\n  x: int\nd = 4");
    assert_eq!(diags.len(), 5, "{diags:#?}");
    assert_eq!(s(body.last().expect("statements")), "(= d 4)");
}

#[test]
fn single_expressions() {
    let mut map = SourceMap::new();
    let file = map.add("a.wr", "x = a + b * 2 # c");
    let (x, diags) = parse_expr_str(&map, file, 4, 13, &ParseOptions::default());
    let x = x.expect("an expression");
    assert!(diags.is_empty());
    assert_eq!(e(&x), "(Add a (Mul b 2))");
    assert_eq!((x.span.lo, x.span.hi), (4, 13));
    let (x, diags) = parse_expr_str(&map, file, 4, 7, &ParseOptions::default());
    assert!(x.is_none() && diags.len() == 1);
}
