//! Hand-written programs in typed IR, compiled and run with Node.js.

use super::*;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use BinOp as B;
use Builtin as F;
use ExprKind as E;
use StmtKind as S;

pub const INT: TypeId = TypeTable::INT;
pub const FLOAT: TypeId = TypeTable::FLOAT;
pub const STR: TypeId = TypeTable::STR;
pub const BOOL: TypeId = TypeTable::BOOL;
pub const UNIT: TypeId = TypeTable::UNIT;

pub fn span(line: u32) -> Span {
    // The test source has one character per line.
    Span { file: FileId(0), lo: (line - 1) * 2, hi: (line - 1) * 2 + 1 }
}

pub fn e(kind: ExprKind, ty: TypeId) -> Expr {
    Expr { kind, ty, span: span(1) }
}
pub fn s(kind: StmtKind) -> Stmt {
    Stmt { kind, span: span(1) }
}
pub fn bx(e: Expr) -> Box<Expr> {
    Box::new(e)
}
pub fn int(v: i128) -> Expr {
    e(E::Int(v), INT)
}
pub fn float(v: f64) -> Expr {
    e(E::Float(v), FLOAT)
}
pub fn text(v: &str) -> Expr {
    e(E::Str(v.into()), STR)
}
pub fn boolean(v: bool) -> Expr {
    e(E::Bool(v), BOOL)
}
pub fn bin(op: BinOp, a: Expr, b: Expr) -> Expr {
    let ty = if op.is_comparison() { BOOL } else { a.ty };
    e(E::Binary(op, bx(a), bx(b)), ty)
}
pub fn call(f: Builtin, args: Vec<Expr>, ty: TypeId) -> Expr {
    e(E::Builtin(f, args), ty)
}
pub fn show(e: Expr) -> Stmt {
    say(vec![e])
}
pub fn say(mut parts: Vec<Expr>) -> Stmt {
    parts.push(text("\n"));
    s(S::Print { parts, stderr: false })
}
pub fn ret(e: Expr) -> Stmt {
    s(S::Return(Some(e)))
}
pub fn assign(a: Expr, b: Expr) -> Stmt {
    s(S::Assign(a, b))
}
pub fn run(e: Expr) -> Stmt {
    s(S::Expr(e))
}
pub fn block(stmts: Vec<Stmt>, v: Expr) -> Expr {
    let ty = v.ty;
    e(E::Block(stmts, bx(v)), ty)
}
pub fn field(b: Expr, i: u32, ty: TypeId) -> Expr {
    e(E::Field(bx(b), i), ty)
}
pub fn index(xs: Expr, i: Expr, ty: TypeId) -> Expr {
    e(E::Index { list: bx(xs), index: bx(i), unchecked: false }, ty)
}

/// A function under construction.
pub struct Body {
    pub f: Func,
}

impl Body {
    pub fn new(name: &str, params: &[(&str, TypeId)], ret: TypeId) -> Self {
        let mut b = Body {
            f: Func {
                name: name.into(),
                symbol: name.into(),
                params: vec![],
                captures: vec![],
                ret,
                locals: vec![],
                body: vec![],
                raises: false,
                self_inout: false,
                is_closure: false,
                origin: None,
                called: None,
                called_as: None,
                export: None,
                defaults: vec![],
                span: span(1),
            },
        };
        for (n, ty) in params {
            let v = b.local(n, *ty);
            if let E::Local(l) = v.kind {
                b.f.params.push(l);
            }
        }
        b
    }
    pub fn local(&mut self, name: &str, ty: TypeId) -> Expr {
        self.f.locals.push(Local { name: name.into(), ty, boxed: false, mutated: false, hidden: false });
        e(E::Local(LocalId(self.f.locals.len() as u32 - 1)), ty)
    }
    /// Declares and returns the variable.
    pub fn set(&mut self, name: &str, v: Expr) -> Expr {
        let l = self.local(name, v.ty);
        self.f.body.push(let_(&l, v));
        l
    }
    pub fn add(&mut self, s: Stmt) -> &mut Self {
        self.f.body.push(s);
        self
    }
}

pub fn id(l: &Expr) -> LocalId {
    match l.kind {
        E::Local(l) => l,
        _ => panic!("not a local"),
    }
}
pub fn let_(l: &Expr, v: Expr) -> Stmt {
    s(S::Let(id(l), Some(v)))
}
pub fn for_(var: &Expr, a: Expr, b: Expr, step: i64, body: Vec<Stmt>) -> Stmt {
    s(S::ForRange { var: id(var), start: a, end: b, step, body })
}

pub struct Prog {
    pub p: Program,
    map: SourceMap,
}

pub struct Ran {
    pub out: String,
    pub err: String,
    pub code: i32,
}

impl Prog {
    pub fn new() -> Self {
        let mut map = SourceMap::default();
        map.add("test.wr", "x\n".repeat(200));
        let p = Program {
            types: TypeTable::new(),
            classes: vec![Class {
                name: "Error".into(),
                symbol: "Error".into(),
                base: None,
                fields: vec![Field { name: "message".into(), ty: STR }],
                vtable: vec![],
                del: None,
            }],
            structs: vec![],
            enums: vec![],
            globals: vec![],
            funcs: vec![],
            externs: vec![],
            slots: vec![],
            main: FuncId(0),
            uncaught: None,
            key_ops: Default::default(),
            error_class: ClassId(0),
            any_closure_raises: false,
            std_modules: vec![],
        };
        Prog { p, map }
    }
    pub fn ty(&mut self, t: Type) -> TypeId {
        self.p.types.intern(t)
    }
    pub fn list(&mut self, t: TypeId) -> TypeId {
        self.ty(Type::List(t))
    }
    pub fn func(&mut self, b: Body) -> FuncId {
        self.p.funcs.push(b.f);
        FuncId(self.p.funcs.len() as u32 - 1)
    }
    pub fn strukt(&mut self, name: &str, fields: &[(&str, TypeId)]) -> (StructId, TypeId) {
        let fields = fields.iter().map(|(n, ty)| Field { name: n.to_string(), ty: *ty }).collect();
        self.p.structs.push(Struct { name: name.into(), symbol: name.into(), fields });
        let id = StructId(self.p.structs.len() as u32 - 1);
        (id, self.ty(Type::Struct(id)))
    }
    pub fn with(&self, p: Program) -> Self {
        Prog { p, map: self.map.clone() }
    }
    pub fn compile(&self, lib: bool) -> JsOutput {
        emit(&self.p, &self.map, &JsOptions { lib })
    }
    pub fn finish(mut self, main: Body) -> Self {
        self.p.main = self.func(main);
        self
    }
    pub fn run(self, main: Body) -> Ran {
        self.finish(main).ran("")
    }
    /// `after`: JavaScript that is appended to the module.
    pub fn ran(&self, after: &str) -> Ran {
        node(&(self.compile(false).code + after))
    }
}

/// For `import`: Node takes no plain paths of Windows.
pub fn url(path: &std::path::Path) -> String {
    let path = path.to_str().unwrap();
    if cfg!(windows) { format!("file:///{}", path.replace('\\', "/")) } else { path.to_string() }
}

pub fn node(code: &str) -> Ran {
    node_with(code, "")
}

pub fn node_with(code: &str, input: &str) -> Ran {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("wear-js-{}-{n}.mjs", std::process::id()));
    std::fs::write(&path, code).unwrap();
    let mut child = Command::new("node")
        .args([path.to_str().unwrap(), "one", "two \u{1f600}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is needed for the tests");
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_string();
    let writer = std::thread::spawn(move || drop(stdin.write_all(input.as_bytes())));
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    let ran = Ran {
        out: String::from_utf8(out.stdout).unwrap(),
        err: String::from_utf8(out.stderr).unwrap(),
        code: out.status.code().unwrap_or(-1),
    };
    if std::env::var_os("WEAR_JS_SHOW").is_some() {
        eprintln!("{code}\n--> {} {}{}", ran.code, ran.out, ran.err);
    }
    let _ = std::fs::remove_file(&path);
    ran
}

#[track_caller]
pub fn expect(ran: Ran, out: &str) {
    assert_eq!((ran.out.as_str(), ran.err.as_str(), ran.code), (out, "", 0));
}

/// Prints every expression on its own line.
#[track_caller]
pub fn values(list: Vec<(Expr, &str)>) {
    let mut main = Body::new("main", &[], UNIT);
    let mut want = String::new();
    for (v, text) in list {
        main.add(show(v));
        want.push_str(text);
        want.push('\n');
    }
    expect(Prog::new().run(main), &want);
}

#[test]
fn hello() {
    let mut main = Body::new("main", &[], UNIT);
    main.add(show(text("Halo, dunia! \u{1f600} ${x} `\\` \"q\"")));
    let p = Prog::new().finish(main);
    let code = p.compile(false).code;
    assert!(code.len() < 6000, "{} bytes", code.len());
    expect(p.ran(""), "Halo, dunia! \u{1f600} ${x} `\\` \"q\"\n");
}

/// Hides a value from constant propagation.
fn opaque(main: &mut Body, v: Expr) -> Expr {
    let l = main.set("v", v);
    let id = l.clone();
    // An assignment that never happens.
    main.add(s(S::If(bin(B::Gt, call(F::TimeNow, vec![], FLOAT), float(1e18)), vec![assign(id, l.clone())], vec![])));
    l
}

#[test]
fn int_arithmetic() {
    let mask = |v: i128| v as i64 as i128;
    let cases: Vec<(BinOp, i128, i128, i128)> = vec![
        (B::Add, 2, 3, 5),
        (B::Mul, 0, -5, 0),
        (B::Mul, 94906265, 94906265, 94906265 * 94906265),
        (B::FloorDiv, -7, 2, -4),
        (B::FloorDiv, 7, -2, -4),
        (B::FloorDiv, 0, -2, 0),
        (B::FloorDiv, 9007199254740991, 2, 4503599627370495),
        (B::Mod, -7, 2, 1),
        (B::Mod, 7, -2, -1),
        (B::Mod, -6, 2, 0),
        (B::BitAnd, 0xff00ff00ff, 0x0ff00ff00f, 0xff00ff00ff & 0x0ff00ff00f),
        (B::BitAnd, -2, 0xffffffff, 0xfffffffe),
        (B::BitAnd, -2, 0xffff00000000, 0xffff00000000),
        (B::BitOr, 1 << 40, 5, (1 << 40) | 5),
        (B::BitXor, -1, 1 << 40, -1 ^ (1 << 40)),
        (B::Shl, 1, 52, 1 << 52),
        (B::Shl, -3, 4, -48),
        (B::Shl, 1, 64, 0),
        (B::Shl, (1 << 40) + 1, 60, mask(((1 << 40) + 1) << 60)),
        (B::Shr, -5, 1, -3),
        (B::Shr, -5, 70, -1),
        (B::Shr, 1 << 50, 45, 32),
    ];
    // 2^60 itself does not fit.
    let cases = cases.into_iter().filter(|c| c.3.abs() < 1 << 53);
    let mut main = Body::new("main", &[], UNIT);
    let mut want = String::new();
    for (op, a, b, r) in cases {
        // With known values, with known right side and with unknown values.
        let x = opaque(&mut main, int(a));
        let y = opaque(&mut main, int(b));
        main.add(say(vec![
            bin(op, int(a), int(b)),
            text(" "),
            bin(op, x.clone(), int(b)),
            text(" "),
            bin(op, int(a), y.clone()),
            text(" "),
            bin(op, x, y),
        ]));
        want.push_str(&format!("{r} {r} {r} {r}\n"));
    }
    let x = opaque(&mut main, int(0));
    main.add(show(call(F::FloatToStr, vec![e(E::Cast(bx(e(E::Unary(UnOp::Neg, bx(x)), INT))), FLOAT)], STR)));
    want.push_str("0.0\n");
    expect(Prog::new().run(main), &want);
}

#[test]
fn small_ints_wrap() {
    let kinds = [IntKind::I8, IntKind::U8, IntKind::I16, IntKind::U16, IntKind::I32, IntKind::U32];
    let mut p = Prog::new();
    let mut main = Body::new("main", &[], UNIT);
    let mut want = String::new();
    let wrap = |v: i128, k: IntKind| {
        let m = v.rem_euclid(1 << k.bits());
        if k.signed() && m > k.max() { m - (1 << k.bits()) } else { m }
    };
    for k in kinds {
        let ty = p.ty(Type::Int(k));
        for (a, b) in [(k.max(), k.max()), (k.min(), k.max()), (k.max() - 1, 3), (k.min(), 1), (5, k.max())] {
            let lit = |v: i128| e(E::Int(v), ty);
            for (op, r) in [
                (B::Add, a + b),
                (B::Sub, a - b),
                (B::Mul, a * b),
                (B::FloorDiv, a.div_euclid(b)),
                (B::Mod, a.rem_euclid(b)),
                (B::BitAnd, a & b),
                (B::BitOr, a | b),
                (B::BitXor, a ^ b),
                (B::Shl, a << (b.min(40))),
                (B::Shr, a >> (b.min(40))),
            ] {
                let x = opaque(&mut main, lit(a));
                let y = opaque(&mut main, lit(b));
                main.add(say(vec![bin(op, lit(a), lit(b)), text(" "), bin(op, x.clone(), lit(b)), text(" "), bin(op, x, y)]));
                let r = wrap(r, k);
                want.push_str(&format!("{r} {r} {r}\n"));
            }
            let x = opaque(&mut main, lit(a));
            main.add(say(vec![
                e(E::Unary(UnOp::Neg, bx(x.clone())), ty),
                text(" "),
                e(E::Unary(UnOp::BitNot, bx(x)), ty),
            ]));
            want.push_str(&format!("{} {}\n", wrap(-a, k), wrap(!a, k)));
        }
    }
    expect(p.run(main), &want);
}

#[test]
fn overflow_and_other_panics() {
    let wide = "panic: integer overflow: use the wasm or native target for 64-bit integers\n  at test.wr:7\n";
    let at = |line, kind, ty| Expr { kind, ty, span: span(line) };
    let max = || int(9007199254740991);
    for (make, message) in [
        (at(7, E::Binary(B::Add, bx(max()), bx(int(1))), INT), wide),
        (at(7, E::Binary(B::Mul, bx(max()), bx(int(-2))), INT), wide),
        (at(7, E::Int(1 << 60), INT), wide),
        (at(7, E::Binary(B::FloorDiv, bx(int(1)), bx(int(0))), INT), "panic: integer division by zero\n  at test.wr:7\n"),
        (at(7, E::Binary(B::Shl, bx(int(1)), bx(int(-1))), INT), "panic: negative shift count\n  at test.wr:7\n"),
        (at(9, E::Builtin(F::StrIndex, vec![text("abc"), int(3)]), STR), "panic: index out of range: index 3, length 3\n  at test.wr:9\n"),
        (at(9, E::Builtin(F::StrChr, vec![int(0xd800)]), STR), "panic: invalid code point: 55296\n  at test.wr:9\n"),
    ] {
        let mut main = Body::new("main", &[], UNIT);
        main.add(show(text("before")));
        main.add(show(make));
        main.add(show(text("after")));
        let ran = Prog::new().run(main);
        assert_eq!((ran.out.as_str(), ran.err.as_str(), ran.code), ("before\n", message, 101));
    }
    // In a loop, where the check is written differently.
    let mut main = Body::new("main", &[], UNIT);
    let n = main.set("n", int(1));
    let i = main.local("i", INT);
    let grow = Stmt { kind: S::OpAssign(n.clone(), B::Mul, int(3)), span: span(7) };
    main.add(for_(&i, int(0), int(100), 1, vec![grow]));
    main.add(show(n));
    let ran = Prog::new().run(main);
    assert_eq!((ran.out.as_str(), ran.err.as_str(), ran.code), ("", wide, 101));
}

#[test]
fn infinite_recursion() {
    let mut p = Prog::new();
    let mut f = Body::new("f", &[("n", INT)], INT);
    let n = e(E::Local(LocalId(0)), INT);
    f.add(ret(bin(B::Add, e(E::Call(FuncId(0), vec![bin(B::Add, n, int(1))]), INT), int(1))));
    let f = p.func(f);
    let mut main = Body::new("main", &[], UNIT);
    main.add(show(e(E::Call(f, vec![int(0)]), INT)));
    let ran = p.run(main);
    assert_eq!((ran.err.as_str(), ran.code), ("panic: stack overflow (infinite recursion?)\n", 101));
}

#[test]
fn floats() {
    let f = |v: f64| call(F::FloatToStr, vec![float(v)], STR);
    let fixed = |v: f64, n: i128| call(F::FloatToFixed, vec![float(v), int(n)], STR);
    values(vec![
        (f(1.0), "1.0"),
        (f(-0.0), "-0.0"),
        (f(0.1 + 0.2), "0.30000000000000004"),
        (f(1e15), "1000000000000000.0"),
        (f(1e16), "1e+16"),
        (f(123456789012345680.0), "1.2345678901234568e+17"),
        (f(0.0001), "0.0001"),
        (f(0.00001), "1e-05"),
        (f(1.5e-7), "1.5e-07"),
        (f(1e100), "1e+100"),
        (f(f64::INFINITY), "inf"),
        (f(f64::NEG_INFINITY), "-inf"),
        (f(f64::NAN), "nan"),
        (f(f64::MIN_POSITIVE), "2.2250738585072014e-308"),
        (float(2.5), "2.5"),
        (fixed(2.5, 0), "2"),
        (fixed(3.5, 0), "4"),
        (fixed(0.125, 2), "0.12"),
        (fixed(0.375, 2), "0.38"),
        (fixed(1.005, 2), "1.00"),
        (fixed(-0.001, 2), "-0.00"),
        (fixed(1e22, 1), "10000000000000000000000.0"),
        (fixed(0.1, 30), "0.100000000000000005551115123126"),
        (bin(B::Mod, float(-7.5), float(2.0)), "0.5"),
        (bin(B::Mod, float(7.5), float(-2.0)), "-0.5"),
        (bin(B::FloorDiv, float(-7.5), float(2.0)), "-4.0"),
        (bin(B::Div, float(1.0), float(0.0)), "inf"),
        (call(F::RoundEven, vec![float(2.5)], FLOAT), "2.0"),
        (call(F::RoundEven, vec![float(-0.4)], FLOAT), "-0.0"),
        (call(F::RoundEven, vec![float(0.49999999999999994)], FLOAT), "0.0"),
        (e(E::Cast(bx(float(-2.9))), INT), "-2"),
        (e(E::Cast(bx(float(f64::NAN))), INT), "0"),
        (e(E::Cast(bx(float(1e300))), INT), "9007199254740991"),
    ]);
}

/// `$float` and `$float32` against Rust, which prints the shortest digits as well.
#[test]
fn float_text_matches_rust() {
    let mut code = runtime::select(&["$float", "$float32", "$fixed"].into());
    code.push_str("const f = new Float64Array(1), u = new BigUint64Array(f.buffer), g = new Float32Array(1), v = new Uint32Array(g.buffer);\n");
    code.push_str("const out = [];\n");
    let mut want = String::new();
    let mut x = 88172645463325252u64;
    let mut cases = vec![];
    for i in 0..4000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        cases.push((x, if i % 4 == 0 { (x as u32) & 0xff800000 } else { x as u32 }));
    }
    let list: Vec<String> = cases.iter().map(|(a, b)| format!("[{a}n,{b}]")).collect();
    code.push_str(&format!("for (const [a, b] of [{}]) {{ u[0] = a; v[0] = b; out.push($float(f[0]) + ' ' + $float32(g[0])); }}\nconsole.log(out.join('\\n'));", list.join(",")));
    let python = |digits: String| {
        // Rust writes `1.5e-7`, Python `1.5e-07`.
        let (head, exp) = digits.split_once('e').unwrap();
        let exp: i32 = exp.parse().unwrap();
        if (-4..16).contains(&exp) {
            return None;
        }
        Some(format!("{head}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs()))
    };
    for (a, b) in cases {
        let (a, b) = (f64::from_bits(a), f32::from_bits(b));
        let a = if a.is_finite() { python(format!("{a:e}")).unwrap_or_else(|| format!("{a:?}")) } else { format!("{a}").to_lowercase() };
        let b = if b.is_finite() { python(format!("{b:e}")).unwrap_or_else(|| format!("{b:?}")) } else { format!("{b}").to_lowercase() };
        want.push_str(&format!("{a} {b}\n"));
    }
    let ran = node(&code);
    for (a, b) in ran.out.lines().zip(want.lines()) {
        for (a, b) in a.split(' ').zip(b.split(' ')) {
            // With two equally near results Rust takes the upper one; Python takes the even one.
            let tie = a.len() == b.len() && a.parse::<f64>() == b.parse::<f64>() && a.ends_with(['0', '2', '4', '6', '8']);
            assert!(a == b || tie, "{a} {b}");
        }
    }
    assert_eq!(ran.out.lines().count(), 4000, "{}", ran.err);
}

#[test]
fn strings() {
    let i = |f: Builtin, args: Vec<Expr>| call(f, args, INT);
    let t = |f: Builtin, args: Vec<Expr>| call(f, args, STR);
    let smile = "a\u{1f600}bc\u{e9}";
    values(vec![
        (i(F::StrLen, vec![text(smile)]), "5"),
        (t(F::StrIndex, vec![text(smile), int(1)]), "\u{1f600}"),
        (t(F::StrIndex, vec![text(smile), int(-1)]), "\u{e9}"),
        (t(F::StrSlice, vec![text(smile), int(1), int(3)]), "\u{1f600}b"),
        (t(F::StrSlice, vec![text(smile), int(-3), int(100)]), "bc\u{e9}"),
        (t(F::StrSlice, vec![text("abc"), int(2), int(1)]), ""),
        (i(F::StrFind, vec![text(smile), text("c"), int(0)]), "3"),
        (i(F::StrFind, vec![text(smile), text("a"), int(1)]), "-1"),
        (i(F::StrRFind, vec![text("abcabc"), text("b")]), "4"),
        (i(F::StrCmp, vec![text("\u{ffff}"), text("\u{1f600}")]), "-1"),
        (i(F::StrCmp, vec![text("b"), text("abc")]), "1"),
        (i(F::StrOrd, vec![text("\u{1f600}")]), "128512"),
        (t(F::StrChr, vec![int(128512)]), "\u{1f600}"),
        (t(F::StrReplace, vec![text("a$b$"), text("$"), text("$&")]), "a$&b$&"),
        (t(F::StrUpper, vec![text("stra\u{df}e")]), "STRA\u{df}E"),
        (t(F::StrStrip, vec![text("  x "), text(" "), int(1)]), "x "),
        (t(F::StrRepeat, vec![text("ab"), int(3)]), "ababab"),
        (t(F::StrRepeat, vec![text("ab"), int(-3)]), ""),
        (call(F::StrStartsWith, vec![text("abc"), text("ab")], BOOL), "true"),
        (t(F::StrConcat, vec![text("n="), t(F::IntToStr, vec![int(5)]), text(" "), t(F::FloatToStr, vec![float(1.0)])]), "n=5 1.0"),
    ]);
}

#[test]
fn text_that_html_would_misread() {
    assert_eq!(js::quote("a<b></SCRIPT><!--x"), r#""a<b>\x3c/SCRIPT>\x3c!--x""#);
    values(vec![(call(F::StrConcat, vec![text("</script>"), call(F::IntToStr, vec![int(1)], STR)], STR), "</script>1")]);
}

#[test]
fn string_loops_stay_linear() {
    let mut p = Prog::new();
    let mut main = Body::new("main", &[], UNIT);
    let word = main.set("s", call(F::StrRepeat, vec![text("ab\u{1f600}"), int(200000)], STR));
    let n = main.set("n", int(0));
    let i = main.local("i", INT);
    let same = call(F::StrEq, vec![call(F::StrIndex, vec![word.clone(), i.clone()], STR), text("\u{1f600}")], BOOL);
    main.add(for_(
        &i,
        int(0),
        call(F::StrLen, vec![word.clone()], INT),
        1,
        vec![s(S::If(same, vec![s(S::OpAssign(n.clone(), B::Add, int(1)))], vec![]))],
    ));
    main.add(show(n));
    let start = std::time::Instant::now();
    let _ = p.list(INT);
    expect(p.run(main), "200000\n");
    assert!(start.elapsed().as_secs() < 5);
}

#[test]
fn control_flow() {
    let mut main = Body::new("main", &[], UNIT);
    let i = main.set("i", int(0));
    let body = vec![
        s(S::If(bin(B::Eq, bin(B::Mod, i.clone(), int(2)), int(0)), vec![s(S::Continue)], vec![])),
        s(S::If(bin(B::Gt, i.clone(), int(7)), vec![s(S::Break)], vec![])),
        show(i.clone()),
    ];
    main.add(s(S::Loop {
        cond: bin(B::Lt, i.clone(), int(100)),
        body: body.clone(),
        step: vec![s(S::OpAssign(i.clone(), B::Add, int(1)))],
    }));
    // A step that cannot be part of the `for` line.
    main.add(assign(i.clone(), int(0)));
    main.add(s(S::Loop {
        cond: boolean(true),
        body,
        step: vec![
            s(S::If(bin(B::Eq, i.clone(), int(2)), vec![show(text("two"))], vec![])),
            s(S::OpAssign(i.clone(), B::Add, int(1))),
        ],
    }));
    let k = main.local("k", INT);
    main.add(for_(&k, int(5), int(0), -2, vec![assign(k.clone(), bin(B::Mul, k.clone(), int(10))), show(k.clone())]));
    expect(Prog::new().run(main), "1\n3\n5\n7\n1\ntwo\n3\n5\n7\n50\n30\n10\n");
}

/// `note(x)` prints and returns its argument.
fn note(p: &mut Prog) -> impl Fn(i128) -> Expr {
    let mut f = Body::new("note", &[("x", INT)], INT);
    let x = e(E::Local(LocalId(0)), INT);
    f.add(show(x.clone())).add(ret(x));
    let f = p.func(f);
    move |v| e(E::Call(f, vec![int(v)]), INT)
}

#[test]
fn hoisting_keeps_order_and_laziness() {
    let mut p = Prog::new();
    let note = note(&mut p);
    let mut main = Body::new("main", &[], UNIT);
    // note(1) + { print("block"); for ... ; note(2) } + note(3)
    let k = main.local("k", INT);
    let hard = |v: i128| block(vec![show(text("block")), for_(&k, int(0), int(1), 1, vec![show(text("loop"))])], note(v));
    main.add(show(bin(B::Add, bin(B::Add, note(1), hard(2)), note(3))));
    let no = || bin(B::Eq, note(10), int(11));
    let yes = || bin(B::Eq, note(12), int(12));
    main.add(show(e(E::And(bx(no()), bx(bin(B::Eq, hard(4), int(4)))), BOOL)));
    main.add(show(e(E::Or(bx(no()), bx(bin(B::Eq, hard(4), int(4)))), BOOL)));
    main.add(show(e(E::Cond(bx(yes()), bx(hard(5)), bx(hard(6))), INT)));
    // A soft block in a lazy place becomes a comma expression.
    let t = main.local("t", INT);
    let soft = block(vec![let_(&t, note(20))], bin(B::Mul, t.clone(), t.clone()));
    main.add(show(e(E::Cond(bx(yes()), bx(soft), bx(int(0))), INT)));
    // As the condition of a loop.
    let n = main.set("n", int(0));
    let cond = block(vec![s(S::OpAssign(n.clone(), B::Add, int(1)))], bin(B::Lt, n.clone(), int(3)));
    main.add(s(S::Loop { cond, body: vec![show(n.clone())], step: vec![] }));
    let cond = block(
        vec![for_(&k, int(0), int(1), 1, vec![s(S::OpAssign(n.clone(), B::Add, int(1)))])],
        bin(B::Lt, n.clone(), int(6)),
    );
    main.add(s(S::Loop { cond, body: vec![show(n.clone())], step: vec![] }));
    expect(
        p.run(main),
        "1\nblock\nloop\n2\n3\n6\n10\nfalse\n10\nblock\nloop\n4\ntrue\n12\nblock\nloop\n5\n5\n12\n20\n400\n1\n2\n4\n5\n",
    );
}

#[test]
fn structs_are_values() {
    let mut p = Prog::new();
    let (v, vec2) = p.strukt("Vec", &[("x", FLOAT), ("y", FLOAT)]);
    let (b, ball) = p.strukt("Ball", &[("pos", vec2), ("name", STR)]);
    let vecs = p.list(vec2);
    let balls = p.list(ball);
    let new = |x: f64, y: f64| e(E::StructLit(v, vec![float(x), float(y)]), vec2);
    let x = |b: Expr| field(b, 0, FLOAT);
    // def grow(inout self): self.x += 1
    let mut grow = Body::new("grow", &[("self", vec2)], UNIT);
    grow.f.self_inout = true;
    let this = e(E::Local(LocalId(0)), vec2);
    grow.add(s(S::OpAssign(x(this.clone()), B::Add, float(1.0))));
    let grow = p.func(grow);
    // def reset(inout self): self = Vec(0, 0)
    let mut reset = Body::new("reset", &[("self", vec2)], UNIT);
    reset.f.self_inout = true;
    reset.add(assign(this.clone(), new(0.0, 0.0)));
    let reset = p.func(reset);
    // def moved(v): v.x = 100; return v
    let mut moved = Body::new("moved", &[("v", vec2)], vec2);
    moved.add(assign(x(this.clone()), float(100.0))).add(ret(this.clone()));
    let moved = p.func(moved);
    // def same(v): return v
    let mut same = Body::new("same", &[("v", vec2)], vec2);
    same.add(ret(this));
    let same = p.func(same);

    let mut main = Body::new("main", &[], UNIT);
    let a = main.set("a", new(1.0, 2.0));
    let c = main.set("c", a.clone());
    main.add(assign(x(a.clone()), float(5.0)));
    main.add(show(x(c.clone())));
    let xs = main.set("xs", e(E::ListLit(vec![a.clone(), a.clone(), c.clone()]), vecs));
    main.add(assign(x(index(xs.clone(), int(0), vec2)), float(7.0)));
    main.add(say(vec![x(index(xs.clone(), int(0), vec2)), text(" "), x(index(xs.clone(), int(1), vec2)), text(" "), x(a.clone())]));
    main.add(run(e(E::Call(grow, vec![index(xs.clone(), int(1), vec2)]), UNIT)));
    main.add(run(e(E::Call(grow, vec![a.clone()]), UNIT)));
    main.add(say(vec![x(index(xs.clone(), int(1), vec2)), text(" "), x(a.clone())]));
    let d = main.set("d", index(xs.clone(), int(0), vec2));
    main.add(run(e(E::Call(reset, vec![index(xs.clone(), int(0), vec2)]), UNIT)));
    main.add(say(vec![x(d.clone()), text(" "), x(index(xs.clone(), int(0), vec2))]));
    main.add(show(x(e(E::Call(moved, vec![a.clone()]), vec2))));
    main.add(show(x(a.clone())));
    let f = main.set("f", e(E::Call(same, vec![a.clone()]), vec2));
    main.add(assign(x(f.clone()), float(-1.0)));
    main.add(show(x(a.clone())));
    // Nested: balls[0].pos.x changes the element.
    let bs = main.set("bs", e(E::ListLit(vec![e(E::StructLit(b, vec![a.clone(), text("b")]), ball)]), balls));
    let copy = main.set("copy", call(F::ListCopy, vec![bs.clone()], balls));
    let first = |l: &Expr| field(index(l.clone(), int(0), ball), 0, vec2);
    main.add(s(S::OpAssign(x(first(&bs)), B::Mul, float(2.0))));
    main.add(run(e(E::Call(grow, vec![first(&bs)]), UNIT)));
    main.add(say(vec![x(first(&bs)), text(" "), x(first(&copy)), text(" "), x(a.clone())]));
    // Taken out of one list, still in another.
    let ys = main.set("ys", e(E::ListLit(vec![]), vecs));
    main.add(run(call(F::ListPush, vec![ys.clone(), index(xs.clone(), int(2), vec2)], UNIT)));
    let g = main.set("g", call(F::ListPop, vec![ys.clone()], vec2));
    main.add(assign(x(g.clone()), float(9.0)));
    main.add(show(x(index(xs.clone(), int(2), vec2))));
    expect(p.run(main), "1.0\n7.0 5.0 5.0\n6.0 6.0\n7.0 0.0\n100.0\n6.0\n6.0\n13.0 6.0 6.0\n1.0\n");
}

#[test]
fn structs_without_changes_are_not_copied() {
    let mut p = Prog::new();
    let (v, vec2) = p.strukt("Vec", &[("x", FLOAT)]);
    let vecs = p.list(vec2);
    let mut main = Body::new("main", &[], UNIT);
    let a = main.set("a", e(E::StructLit(v, vec![float(1.0)]), vec2));
    let xs = main.set("xs", e(E::ListLit(vec![a.clone(), a.clone()]), vecs));
    main.add(show(field(index(xs, int(1), vec2), 0, FLOAT)));
    let p = p.finish(main);
    assert!(!p.compile(false).code.contains("$copy"));
    expect(p.ran(""), "1.0\n");
}

#[test]
fn closures() {
    let mut p = Prog::new();
    let f = p.ty(Type::Func { params: vec![], ret: INT });
    let g = p.ty(Type::Func { params: vec![INT], ret: INT });
    let fs = p.list(f);
    // Each closure of a loop has its own variable.
    let mut get = Body::new("get", &[], INT);
    get.f.is_closure = true;
    let n = get.local("n", INT);
    get.f.captures = vec![id(&n)];
    get.add(s(S::OpAssign(n.clone(), B::Add, int(1)))).add(ret(n));
    get.f.locals[0].boxed = true;
    let get = p.func(get);
    let mut fact = Body::new("fact", &[("n", INT)], INT);
    fact.f.is_closure = true;
    let n = e(E::Local(LocalId(0)), INT);
    let again = e(E::CallClosure(bx(e(E::CurrentClosure, g)), vec![bin(B::Sub, n.clone(), int(1))]), INT);
    fact.add(ret(e(E::Cond(bx(bin(B::Le, n.clone(), int(1))), bx(int(1)), bx(bin(B::Mul, n, again))), INT)));
    let fact = p.func(fact);

    let mut main = Body::new("main", &[], UNIT);
    let list = main.set("fs", e(E::ListLit(vec![]), fs));
    let i = main.local("i", INT);
    let n = main.local("n", INT);
    main.f.locals[2].boxed = true;
    main.add(for_(
        &i,
        int(0),
        int(3),
        1,
        vec![
            let_(&n, bin(B::Mul, i.clone(), int(10))),
            run(call(F::ListPush, vec![list.clone(), e(E::Closure { func: get, captures: vec![id(&n)] }, f)], UNIT)),
            s(S::OpAssign(n.clone(), B::Add, int(5))),
        ],
    ));
    let call_ = |i: i128| e(E::CallClosure(bx(index(list.clone(), int(i), f)), vec![]), INT);
    main.add(say(vec![call_(0), text(" "), call_(1), text(" "), call_(1), text(" "), call_(2)]));
    let fact = main.set("fact", e(E::Closure { func: fact, captures: vec![] }, g));
    main.add(show(e(E::CallClosure(bx(fact), vec![int(10)]), INT)));
    expect(p.run(main), "6 16 17 26\n3628800\n");
}

fn error_class(p: &mut Prog, name: &str, base: u32) -> (ClassId, TypeId) {
    p.p.classes.push(Class {
        name: name.into(),
        symbol: name.into(),
        base: Some(ClassId(base)),
        fields: vec![Field { name: "message".into(), ty: STR }],
        vtable: vec![],
        del: None,
    });
    let id = ClassId(p.p.classes.len() as u32 - 1);
    (id, p.ty(Type::Class(id)))
}

#[test]
fn errors() {
    let mut p = Prog::new();
    let error = p.ty(Type::Class(ClassId(0)));
    let (value, value_ty) = error_class(&mut p, "ValueError", 0);
    let (key, _) = error_class(&mut p, "KeyError", 0);
    let mut fail = Body::new("fail", &[("text", STR)], INT);
    fail.f.raises = true;
    let message = e(E::Local(LocalId(0)), STR);
    let err = fail.set("e", e(E::New(value), value_ty));
    fail.add(assign(field(err.clone(), 0, STR), message));
    fail.add(s(S::Raise(err)));
    let fail = p.func(fail);
    let fail = |t: &str| e(E::Call(fail, vec![text(t)]), INT);

    // def f(n): for i in 0..3: try: if i == n: return i; continue; finally: print("f")
    let mut f = Body::new("f", &[("n", INT)], INT);
    let n = e(E::Local(LocalId(0)), INT);
    let i = f.local("i", INT);
    let body = vec![
        s(S::If(bin(B::Eq, i.clone(), n), vec![ret(i.clone())], vec![])),
        s(S::Continue),
    ];
    let try_ = s(S::Try { body, catches: vec![], finally: Some(vec![show(text("f"))]) });
    f.add(for_(&i, int(0), int(3), 1, vec![try_, show(text("never"))])).add(ret(int(-1)));
    let f = p.func(f);

    let mut main = Body::new("main", &[], UNIT);
    let caught = main.local("e", error);
    let catch = |class, body| Catch { class, var: Some(id(&caught)), body };
    let show_message = |t: &str| say(vec![text(t), field(caught.clone(), 0, STR)]);
    main.add(s(S::Try {
        body: vec![show(fail("one"))],
        catches: vec![catch(key, vec![show_message("key ")]), catch(ClassId(0), vec![show_message("any ")])],
        finally: Some(vec![show(text("finally"))]),
    }));
    main.add(s(S::Try {
        body: vec![s(S::Try {
            body: vec![show(fail("two"))],
            catches: vec![catch(key, vec![show_message("key ")])],
            finally: None,
        })],
        catches: vec![catch(value, vec![show_message("value ")])],
        finally: None,
    }));
    main.add(show(e(E::Call(f, vec![int(1)]), INT)));
    // Panics pass through everything.
    main.add(s(S::Try {
        body: vec![show(bin(B::Mod, int(1), int(0)))],
        catches: vec![catch(ClassId(0), vec![show_message("wrong ")])],
        finally: Some(vec![show(text("wrong"))]),
    }));
    let ran = p.run(main);
    assert_eq!(ran.out, "any one\nfinally\nvalue two\nf\nf\n1\n");
    assert_eq!((ran.err.as_str(), ran.code), ("panic: integer division by zero\n  at test.wr:1\n", 101));
}

#[test]
fn classes() {
    let mut p = Prog::new();
    let class = |name: &str, base: Option<u32>, fields: &[(&str, TypeId)], vtable: Vec<Option<FuncId>>| Class {
        name: name.into(),
        symbol: name.into(),
        base: base.map(ClassId),
        fields: fields.iter().map(|(n, t)| Field { name: n.to_string(), ty: *t }).collect(),
        vtable,
        del: None,
    };
    let (animal, dog) = (p.ty(Type::Class(ClassId(1))), p.ty(Type::Class(ClassId(2))));
    let this = |ty| e(E::Local(LocalId(0)), ty);
    let mut a = Body::new("Animal_speak", &[("self", animal), ("n", INT)], STR);
    a.add(ret(text("...")));
    let a = p.func(a);
    let mut d = Body::new("Dog_speak", &[("self", dog), ("n", INT)], STR);
    d.add(ret(call(F::StrRepeat, vec![field(this(dog), 1, STR), e(E::Local(LocalId(1)), INT)], STR)));
    let d = p.func(d);
    p.p.classes[0].vtable = vec![None];
    p.p.classes.push(class("Animal", None, &[("speak", INT)], vec![Some(a)]));
    p.p.classes.push(class("Dog", Some(1), &[("speak", INT), ("sound", STR)], vec![Some(d)]));
    p.p.slots.push(Slot { name: "speak".into(), class: ClassId(1), params: vec![INT], ret: STR, raises: false });

    let mut main = Body::new("main", &[], UNIT);
    let dog_ = main.set("d", e(E::New(ClassId(2)), dog));
    main.add(assign(field(dog_.clone(), 1, STR), text("wuf")));
    main.add(assign(field(dog_.clone(), 0, INT), int(3)));
    let up = main.set("a", e(E::Upcast(bx(dog_.clone())), animal));
    let list = p.list(animal);
    let xs = main.set("xs", e(E::ListLit(vec![up.clone(), e(E::New(ClassId(1)), animal)]), list));
    let i = main.local("i", INT);
    let item = || index(xs.clone(), i.clone(), animal);
    main.add(for_(
        &i,
        int(0),
        int(2),
        1,
        vec![say(vec![
            e(E::CallVirtual(SlotId(0), vec![item(), int(2)]), STR),
            text(" "),
            e(E::IsInstance(bx(item()), ClassId(2)), BOOL),
            text(" "),
            call(F::ClassName, vec![item()], STR),
        ])],
    ));
    main.add(show(call(F::RefEq, vec![up, e(E::Upcast(bx(dog_)), animal)], BOOL)));
    expect(p.run(main), "wufwuf true Dog\n... false Animal\ntrue\n");
}

#[test]
fn enums_and_optionals() {
    let mut p = Prog::new();
    let variant = |n: &str, f: &[TypeId]| Variant {
        name: n.into(),
        fields: f.iter().map(|t| Field { name: String::new(), ty: *t }).collect(),
    };
    p.p.enums.push(Enum { name: "Color".into(), symbol: "Color".into(), variants: vec![variant("Red", &[]), variant("Blue", &[])] });
    p.p.enums.push(Enum {
        name: "Shape".into(),
        symbol: "Shape".into(),
        variants: vec![variant("Empty", &[]), variant("Rect", &[FLOAT, FLOAT])],
    });
    let (color, shape) = (p.ty(Type::Enum(EnumId(0))), p.ty(Type::Enum(EnumId(1))));
    let maybe = p.ty(Type::Optional(INT));
    let mut main = Body::new("main", &[], UNIT);
    let c = main.set("c", e(E::EnumLit(EnumId(0), 1, vec![]), color));
    main.add(show(e(E::EnumTag(bx(c)), INT)));
    let r = main.set("r", e(E::EnumLit(EnumId(1), 1, vec![float(2.0), float(3.0)]), shape));
    let part = |i| e(E::EnumField(bx(r.clone()), 1, i), FLOAT);
    main.add(say(vec![e(E::EnumTag(bx(r.clone())), INT), text(" "), bin(B::Mul, part(0), part(1))]));
    let empty = main.set("empty", e(E::EnumLit(EnumId(1), 0, vec![]), shape));
    main.add(show(e(E::EnumTag(bx(empty)), INT)));
    let parse = |t: &str| call(F::StrParseInt, vec![text(t)], maybe);
    // a ?? b
    let t = main.local("t", maybe);
    let or = |a: Expr, b: Expr| {
        let some = e(E::Unwrap { expr: bx(t.clone()), checked: false }, INT);
        block(vec![let_(&t, a)], e(E::Cond(bx(e(E::IsNone(bx(t.clone())), BOOL)), bx(b), bx(some)), INT))
    };
    main.add(say(vec![or(parse(" -1_000 "), int(1)), text(" "), or(parse("1__0"), int(1)), text(" "), or(parse(""), int(2))]));
    main.add(show(Expr { span: span(4), ..e(E::Unwrap { expr: bx(parse("x")), checked: true }, INT) }));
    let p = p.finish(main);
    assert!(p.compile(false).code.contains(" ?? 1"));
    let ran = p.ran("");
    assert_eq!(ran.out, "1\n1 6.0\n0\n-1000 1 2\n");
    assert_eq!((ran.err.as_str(), ran.code), ("panic: value is none\n  at test.wr:4\n", 101));
}

#[test]
fn dicts() {
    let mut p = Prog::new();
    let d = p.ty(Type::Dict(STR, INT));
    let maybe = p.ty(Type::Optional(INT));
    let mut main = Body::new("main", &[], UNIT);
    let x = main.set("d", e(E::DictLit(vec![(text("b"), int(1)), (text("a"), int(2)), (text("b"), int(3))]), d));
    let at = |k: &str| Expr { span: span(6), ..e(E::DictIndex(bx(x.clone()), bx(text(k))), INT) };
    main.add(assign(at("c"), int(4)));
    main.add(s(S::OpAssign(at("a"), B::Add, int(10))));
    main.add(run(call(F::DictRemove, vec![x.clone(), text("b")], BOOL)));
    main.add(assign(at("b"), int(5)));
    let i = main.set("i", call(F::DictNext, vec![x.clone(), int(0)], INT));
    main.add(s(S::Loop {
        cond: bin(B::Ge, i.clone(), int(0)),
        body: vec![say(vec![
            call(F::DictKeyAt, vec![x.clone(), i.clone()], STR),
            text("="),
            call(F::DictValueAt, vec![x.clone(), i.clone()], INT),
        ])],
        step: vec![assign(i.clone(), call(F::DictNext, vec![x.clone(), bin(B::Add, i.clone(), int(1))], INT))],
    }));
    main.add(show(call(F::DictLen, vec![x.clone()], INT)));
    main.add(show(e(E::IsNone(bx(call(F::DictGet, vec![x.clone(), text("z")], maybe))), BOOL)));
    main.add(show(at("z")));
    let ran = p.run(main);
    assert_eq!(ran.out, "a=12\nc=4\nb=5\n3\ntrue\n");
    assert_eq!((ran.err.as_str(), ran.code), ("panic: key not found: z\n  at test.wr:6\n", 101));
}

/// Keys that are compared by value.
#[test]
fn tuple_keys() {
    let mut p = Prog::new();
    let pair = p.ty(Type::Tuple(vec![INT, INT]));
    let set = p.ty(Type::Set(pair));
    let part = |l: u32, i: u32| e(E::TupleField(bx(e(E::Local(LocalId(l)), pair)), i), INT);
    let mut hash = Body::new("hash", &[("a", pair)], INT);
    let h = |v| call(F::HashInt, vec![v], INT);
    hash.add(ret(call(F::HashCombine, vec![h(part(0, 0)), h(part(0, 1))], INT)));
    let hash = p.func(hash);
    let mut eq = Body::new("eq", &[("a", pair), ("b", pair)], BOOL);
    let same = |i| bin(B::Eq, part(0, i), part(1, i));
    eq.add(ret(e(E::And(bx(same(0)), bx(same(1))), BOOL)));
    let eq = p.func(eq);
    p.p.key_ops.insert(pair, KeyOps { hash, eq });
    let mut main = Body::new("main", &[], UNIT);
    let x = main.set("s", e(E::SetLit(vec![]), set));
    let i = main.local("i", INT);
    let key = |a: Expr| e(E::TupleLit(vec![bin(B::Mod, a.clone(), int(100)), bin(B::Mod, a, int(70))]), pair);
    main.add(for_(&i, int(0), int(10000), 1, vec![run(call(F::SetAdd, vec![x.clone(), key(i.clone())], UNIT))]));
    main.add(show(call(F::SetLen, vec![x.clone()], INT)));
    main.add(for_(&i, int(0), int(690), 1, vec![run(call(F::SetRemove, vec![x.clone(), key(i.clone())], BOOL))]));
    main.add(show(call(F::SetLen, vec![x.clone()], INT)));
    main.add(show(call(F::SetHas, vec![x.clone(), key(int(695))], BOOL)));
    main.add(show(call(F::SetHas, vec![x.clone(), key(int(5))], BOOL)));
    let first = call(F::SetAt, vec![x.clone(), call(F::SetNext, vec![x, int(0)], INT)], pair);
    main.add(show(e(E::TupleField(bx(first), 1), INT)));
    expect(p.run(main), "700\n10\ntrue\nfalse\n60\n");
}

#[test]
fn externs_and_callbacks() {
    let mut p = Prog::new();
    let f = p.ty(Type::Func { params: vec![INT, STR], ret: STR });
    let mut ext = |name: &str, params: Vec<TypeId>, ret: TypeId, js: &str| {
        p.p.externs.push(Extern { name: name.into(), params, ret, c: None, js: Some(js.into()) });
        ExternId(p.p.externs.len() as u32 - 1)
    };
    let hypot = ext("hypot", vec![FLOAT, FLOAT], FLOAT, "Math.hypot");
    let twice = ext("twice", vec![f], STR, "(g) => g(1.9, 'a') + g(2, undefined)");
    let missing = ext("missing", vec![], UNIT, "nowhere.to.be.found");
    let made = ext("made", vec![INT], INT, "((n) => (x) => x + n)(5)");
    let mut g = Body::new("g", &[("n", INT), ("s", STR)], STR);
    g.f.is_closure = true;
    let (n, t) = (e(E::Local(LocalId(0)), INT), e(E::Local(LocalId(1)), STR));
    g.add(ret(call(F::StrConcat, vec![t, call(F::IntToStr, vec![n], STR)], STR)));
    let g = p.func(g);
    let mut main = Body::new("main", &[], UNIT);
    // A local of the same name must not hide the global `Math`.
    main.set("Math", int(1));
    main.add(show(e(E::CallExtern(hypot, vec![float(3.0), float(4.0)]), FLOAT)));
    main.add(show(e(E::CallExtern(twice, vec![e(E::Closure { func: g, captures: vec![] }, f)]), STR)));
    main.add(show(e(E::CallExtern(made, vec![int(1)]), INT)));
    main.add(run(e(E::CallExtern(missing, vec![]), UNIT)));
    let ran = p.run(main);
    assert_eq!(ran.out, "5.0\na1undefined2\n6\n");
    assert!(ran.err.starts_with("panic: JavaScript error: ReferenceError: nowhere"), "{}", ran.err);
    assert_eq!(ran.code, 101);
}

#[test]
fn exports() {
    let mut p = Prog::new();
    let ints = p.list(INT);
    let table = p.ty(Type::Dict(STR, ints));
    let (value, value_ty) = error_class(&mut p, "ValueError", 0);
    let (v, vec2) = p.strukt("Vec", &[("x", FLOAT), ("class", INT)]);
    let l = |i: u32, ty| e(E::Local(LocalId(i)), ty);

    let mut add = Body::new("add", &[("a", INT), ("b", INT)], INT);
    add.f.export = Some("add".into());
    add.add(ret(bin(B::Add, l(0, INT), l(1, INT))));
    p.func(add);
    let mut scale = Body::new("scale", &[("new", INT), ("by", INT)], INT);
    scale.f.export = Some("scale".into());
    scale.f.defaults = vec![None, Some(E::Int(3))];
    scale.add(ret(bin(B::Mul, l(0, INT), l(1, INT))));
    p.func(scale);
    let mut push = Body::new("push", &[("xs", ints), ("names", table)], ints);
    push.f.export = Some("push".into());
    push.add(run(call(F::ListPush, vec![l(0, ints), call(F::DictLen, vec![l(1, table)], INT)], UNIT)));
    push.add(ret(l(0, ints)));
    p.func(push);
    let mut flip = Body::new("flip", &[("v", vec2)], vec2);
    flip.f.export = Some("flip".into());
    let part = |i, ty| field(l(0, vec2), i, ty);
    flip.add(ret(e(E::StructLit(v, vec![e(E::Unary(UnOp::Neg, bx(part(0, FLOAT))), FLOAT), part(1, INT)]), vec2)));
    p.func(flip);
    let mut fail = Body::new("fail", &[], UNIT);
    fail.f.export = Some("delete_".into());
    fail.f.raises = true;
    let err = fail.set("e", e(E::New(value), value_ty));
    fail.add(assign(field(err.clone(), 0, STR), text("bad"))).add(s(S::Raise(err)));
    p.func(fail);
    let mut main = Body::new("main", &[], UNIT);
    main.add(show(text("top level")));
    let p = p.finish(main);
    let out = p.compile(true);
    let dts = out.dts.unwrap();
    assert!(dts.contains("export function add(a: number, b: number): number;"), "{dts}");
    assert!(dts.contains("export function scale(new_: number, by?: number): number;"), "{dts}");
    assert!(dts.contains("export function flip(v: Vec): Vec;"), "{dts}");
    assert!(dts.contains("export interface Vec {\n  x: number;\n  class: number;\n}"), "{dts}");
    assert!(dts.contains("Record<string, Iterable<number>>"), "{dts}");
    let path = std::env::temp_dir().join(format!("wear-js-lib-{}.mjs", std::process::id()));
    std::fs::write(&path, out.code).unwrap();
    let ran = node(&format!(
        r#"import * as m from {:?};
const xs = [1, 2];
console.log(m.scale(2), m.scale(2, 5), m.add(2, 3.7), m.push(xs, {{ a: [1] }}), xs, m.flip({{ x: 1, class: 7 }}));
try {{ m.delete_(); }} catch (e) {{ console.log(e instanceof Error, e.name, e.message, e.stack.split("\n")[0]); }}
try {{ m.add(2 ** 53 - 1, 1); }} catch (e) {{ console.log(e.name, e.message.split(":")[0]); }}
"#,
        url(&path)
    ));
    let _ = std::fs::remove_file(&path);
    assert_eq!(ran.err, "");
    assert_eq!(
        ran.out,
        "top level\n6 10 5 [ 1, 2, 1 ] [ 1, 2 ] { x: -1, class: 7 }\ntrue ValueError bad ValueError: bad\nWearPanic integer overflow\n"
    );
}

#[test]
fn reserved_names() {
    let mut p = Prog::new();
    let mut f = Body::new("delete", &[("new", INT), ("class", INT), ("arguments", INT)], INT);
    let l = |i| e(E::Local(LocalId(i)), INT);
    f.add(ret(bin(B::Add, bin(B::Add, l(0), l(1)), l(2))));
    let f = p.func(f);
    let mut main = Body::new("main", &[], UNIT);
    let x = main.set("await", e(E::Call(f, vec![int(1), int(2), int(3)]), INT));
    let y = main.set("await", x.clone());
    let z = main.set("Map", bin(B::Add, y, x));
    main.add(show(z));
    expect(p.run(main), "12\n");
}

#[test]
fn globals_are_checked() {
    let mut p = Prog::new();
    let error = p.ty(Type::Class(ClassId(0)));
    p.p.globals.push(Global { name: "config".into(), symbol: "config".into(), ty: error, needs_check: true, varies: true });
    p.p.globals.push(Global { name: "count".into(), symbol: "count".into(), ty: INT, needs_check: false, varies: true });
    let mut main = Body::new("main", &[], UNIT);
    let count = e(E::Global(GlobalId(1)), INT);
    main.add(s(S::OpAssign(count.clone(), B::Add, int(2)))).add(show(count));
    main.add(show(field(Expr { span: span(8), ..e(E::Global(GlobalId(0)), error) }, 0, STR)));
    let ran = p.run(main);
    assert_eq!((ran.out.as_str(), ran.code), ("2\n", 101));
    assert_eq!(ran.err, "panic: global 'config' used before it was initialised\n  at test.wr:8\n");
}

/// Random integer expressions against an evaluator with exact arithmetic. Mostly a test of the range
/// analysis, which decides where checks and conversions can be left out.
#[test]
fn random_int_expressions() {
    struct Random(u64);
    impl Random {
        fn next(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) % n
        }
        fn value(&mut self, k: IntKind) -> i128 {
            let (lo, hi) = expr::int_limits(k);
            match self.next(6) {
                0 => lo + self.next(3) as i128,
                1 => hi - self.next(3) as i128,
                2 => 1i128 << self.next(k.bits().min(53) as u64 - 1),
                3 => (self.0 as i64 as i128).clamp(lo, hi),
                _ => self.next(12) as i128 - if k.signed() { 4 } else { 0 },
            }
        }
    }
    /// The value in JavaScript and in native code; None if evaluating it panics there.
    type Both = [Option<i128>; 2];
    fn limits(k: IntKind, native: usize) -> Range {
        if native == 1 { (k.min(), k.max()) } else { expr::int_limits(k) }
    }
    fn wrap(k: IntKind, native: usize, v: i128) -> Option<i128> {
        let m = v.rem_euclid(1 << k.bits());
        let v = if k.signed() && m > k.max() { m - (1 << k.bits()) } else { m };
        let (lo, hi) = limits(k, native);
        (lo..=hi).contains(&v).then_some(v)
    }
    fn checked(k: IntKind, native: usize, v: i128) -> Option<i128> {
        let (lo, hi) = limits(k, native);
        if k.bits() == 64 { (lo..=hi).contains(&v).then_some(v) } else { wrap(k, native, v) }
    }
    fn both(x: Both, f: impl Fn(i128, usize) -> Option<i128>) -> Both {
        [x[0].and_then(|v| f(v, 0)), x[1].and_then(|v| f(v, 1))]
    }
    fn zip(x: Both, y: Both, f: impl Fn(i128, i128, usize) -> Option<i128>) -> Both {
        let one = |n: usize| x[n].zip(y[n]).and_then(|(x, y)| f(x, y, n));
        [one(0), one(1)]
    }
    struct Gen<'p> {
        r: Random,
        p: &'p mut Prog,
        vars: Vec<(Expr, IntKind, i128)>,
    }
    impl Gen<'_> {
        fn make(&mut self, k: IntKind, depth: u32) -> (Expr, Both) {
            let ty = self.p.ty(Type::Int(k));
            if depth == 0 || self.r.next(8) == 0 {
                let vars: Vec<_> = self.vars.iter().filter(|v| v.1 == k).cloned().collect();
                if !vars.is_empty() && self.r.next(3) > 0 {
                    let v = &vars[self.r.next(vars.len() as u64) as usize];
                    return (v.0.clone(), [Some(v.2); 2]);
                }
                let v = self.r.value(k);
                return (e(E::Int(v), ty), [Some(v); 2]);
            }
            match self.r.next(9) {
                0 => {
                    let from = [IntKind::I8, IntKind::U8, IntKind::I16, IntKind::U16, IntKind::I32, IntKind::U32, IntKind::I64, IntKind::U64]
                        [self.r.next(8) as usize];
                    let (a, v) = self.make(from, depth - 1);
                    // A negative number does not fit into a JavaScript u64.
                    (e(E::Cast(bx(a)), ty), both(v, |v, n| if n == 0 && k == IntKind::U64 && v < 0 { None } else { wrap(k, n, v) }))
                }
                1 => {
                    let (a, v) = self.make(k, depth - 1);
                    let op = if self.r.next(2) == 0 { UnOp::Neg } else { UnOp::BitNot };
                    let v = both(v, |v, n| if op == UnOp::Neg { checked(k, n, -v) } else { wrap(k, n, !v) });
                    (e(E::Unary(op, bx(a)), ty), v)
                }
                2 => {
                    let (a, x) = self.make(k, depth - 1);
                    let (b, y) = self.make(k, depth - 1);
                    let op = [B::Lt, B::Le, B::Gt, B::Ge, B::Eq, B::Ne][self.r.next(6) as usize];
                    let c = zip(x, y, |x, y, _| {
                        Some(match op {
                            B::Lt => x < y,
                            B::Le => x <= y,
                            B::Gt => x > y,
                            B::Ge => x >= y,
                            B::Eq => x == y,
                            _ => x != y,
                        } as i128)
                    });
                    let mut test = bin(op, a, b);
                    let not = self.r.next(2) == 0;
                    if not {
                        test = e(E::Unary(UnOp::Not, bx(test)), BOOL);
                    }
                    let (a, x) = self.make(k, depth - 1);
                    let (b, y) = self.make(k, depth - 1);
                    (e(E::Cond(bx(test), bx(a), bx(b)), ty), both(c, |c, n| if (c == 1) != not { x[n] } else { y[n] }))
                }
                n => {
                    let (a, x) = self.make(k, depth - 1);
                    let op = [B::Add, B::Sub, B::Mul, B::FloorDiv, B::Mod, B::BitAnd, B::BitOr, B::BitXor, B::Shl, B::Shr]
                        [((n - 3) as usize + self.r.next(5) as usize) % 10];
                    let (b, y) = if matches!(op, B::Shl | B::Shr) && self.r.next(4) > 0 {
                        let n = self.r.next(70) as i128;
                        (e(E::Int(n), ty), [Some(n); 2])
                    } else if matches!(op, B::Mod | B::BitAnd) && self.r.next(3) == 0 {
                        // Divisors and masks of random number generators.
                        let n = (1i128 << (1 + self.r.next(k.bits().min(50) as u64 - 1) as u32)) - (op == B::BitAnd || self.r.next(2) == 0) as i128;
                        (e(E::Int(n), ty), [Some(n); 2])
                    } else {
                        self.make(k, depth - 1)
                    };
                    let v = zip(x, y, |x, y, native| match op {
                        B::Add => checked(k, native, x + y),
                        B::Sub => checked(k, native, x - y),
                        B::Mul => checked(k, native, x.saturating_mul(y)),
                        B::FloorDiv | B::Mod if y == 0 => None,
                        B::FloorDiv => {
                            let exact = x.rem_euclid(y.abs()) == 0;
                            checked(k, native, (x - x.rem_euclid(y.abs()) - if y < 0 && !exact { y } else { 0 }) / y)
                        }
                        B::Mod => Some(if y > 0 { x.rem_euclid(y) } else { -((-x).rem_euclid(-y)) }),
                        B::BitAnd => wrap(k, native, x & y),
                        B::BitOr => wrap(k, native, x | y),
                        B::BitXor => wrap(k, native, x ^ y),
                        _ if y < 0 => None,
                        B::Shl if y >= k.bits() as i128 => Some(0),
                        B::Shl => wrap(k, native, x << y),
                        _ if y >= k.bits() as i128 => Some(if x < 0 { -1 } else { 0 }),
                        _ => Some(x >> y),
                    });
                    (bin(op, a, b), v)
                }
            }
        }
    }
    let rounds = std::env::var("WEAR_JS_ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(4);
    for round in 0..rounds {
        let mut p = Prog::new();
        let mut main = Body::new("main", &[], UNIT);
        let mut g = Gen { r: Random(0x9e3779b97f4a7c15 ^ (round * 7919 + 1)), p: &mut p, vars: vec![] };
        let kinds = [IntKind::I64, IntKind::I64, IntKind::I64, IntKind::U64, IntKind::I32, IntKind::U32, IntKind::U8, IntKind::I16];
        for i in 0..32 {
            let k = kinds[i % 8];
            let v = g.r.value(k);
            let lit = e(E::Int(v), g.p.ty(Type::Int(k)));
            let var = if i < 16 { opaque(&mut main, lit) } else { main.set("c", lit) };
            g.vars.push((var, k, v));
        }
        let mut want = String::new();
        // Expressions that need more than 53 bits somewhere, and their value in native code. They
        // run one by one after the program.
        let mut large = vec![];
        while want.lines().count() < 400 {
            let k = kinds[g.r.next(8) as usize];
            let (x, v) = g.make(k, 4);
            if let Some(v) = v[0] {
                main.add(show(x));
                want.push_str(&format!("{v}\n"));
            } else if large.len() < 400 {
                large.push((x, v[1]));
            }
        }
        let mut after = String::from("let $lines = '';\n");
        let values: Vec<_> = g.vars.iter().map(|v| v.2.to_string()).collect();
        for (i, (x, _)) in large.iter().enumerate() {
            let params: Vec<_> = main.f.locals.iter().map(|l| (l.name.as_str(), l.ty)).collect();
            let mut f = Body::new(&format!("large{i}"), &params, x.ty);
            f.add(ret(x.clone()));
            p.func(f);
            after.push_str(&format!("try {{ $lines += large{i}({}) + '\\n'; }} catch {{ $lines += 'panic\\n'; }}\n", values.join(", ")));
        }
        after.push_str("console.log($lines);\n");
        let p = p.finish(main);
        let ran = p.ran(&after);
        let code = p.compile(false).code;
        let lines: Vec<&str> = code.lines().filter(|l| l.starts_with("  $print")).collect();
        for (i, (a, b)) in ran.out.lines().zip(want.lines()).enumerate() {
            assert_eq!(a, b, "round {round}: {}", lines[i]);
        }
        let rest: Vec<&str> = ran.out.lines().skip(400).collect();
        assert_eq!((ran.err.as_str(), rest.len()), ("", large.len() + 1));
        for (i, (got, (_, v))) in rest.iter().zip(&large).enumerate() {
            let fits = v.is_some_and(|v| *got == v.to_string());
            let at = code.find(&format!("function large{i}(")).unwrap_or(0);
            assert!(*got == "panic" || fits, "round {round}: got {got}, native {v:?}: {}", code[at..].lines().nth(1).unwrap_or(""));
        }
    }
}

/// What sema makes of `for x in range(start, end, step)` with a step that is not a literal.
fn stepped(b: &mut Body, x: &Expr, start: Expr, end: Expr, step: Expr, body: Vec<Stmt>) -> Stmt {
    let k = b.local("k", INT);
    let count = |high: &Expr, low: &Expr, by: Expr| {
        let n = bin(B::Sub, bin(B::Sub, high.clone(), low.clone()), int(1));
        let rounds = bin(B::Add, bin(B::FloorDiv, n, by), int(1));
        e(E::Cond(bx(bin(B::Gt, high.clone(), low.clone())), bx(rounds), bx(int(0))), INT)
    };
    let down = e(E::Unary(UnOp::Neg, bx(step.clone())), INT);
    let up = bin(B::Gt, step.clone(), int(0));
    let rounds = e(E::Cond(bx(up), bx(count(&end, &start, step.clone())), bx(count(&start, &end, down))), INT);
    let mut stmts = vec![let_(x, bin(B::Add, start, bin(B::Mul, k.clone(), step)))];
    stmts.extend(body);
    for_(&k, int(0), rounds, 1, stmts)
}

#[test]
fn loops_with_variable_step() {
    let mut p = Prog::new();
    let mut f = Body::new("f", &[("a", INT), ("b", INT), ("by", INT)], UNIT);
    let [a, b, by] = [0, 1, 2].map(|i| e(E::Local(LocalId(i)), INT));
    let x = f.local("x", INT);
    let body = vec![s(S::Print { parts: vec![x.clone(), text(" ")], stderr: false })];
    let each = stepped(&mut f, &x, a, b, by, body);
    f.add(each).add(show(text(".")));
    let f = p.func(f);
    let mut main = Body::new("main", &[], UNIT);
    let max = 9007199254740991;
    for (a, b, by) in [(0, 10, 3), (10, 0, -4), (0, 0, 1), (5, 0, 2), (0, 5, -1), (max - 5, max, 4), (-max, max, max)] {
        main.add(run(e(E::Call(f, vec![int(a), int(b), int(by)]), UNIT)));
    }
    let y = main.local("y", INT);
    let up = stepped(&mut main, &y, int(2), int(9), int(3), vec![show(y.clone())]);
    main.add(up);
    let p = p.finish(main);
    let code = p.compile(false).code;
    assert!(code.contains("for (let x = a; by > 0 ? x < b : x > b; x += by) {"), "{code}");
    assert!(code.contains("for (let y = 2; y < 9; y += 3) {"), "{code}");
    let ends = format!("{} {} .\n-{max} 0 .\n2\n5\n8\n", max - 5, max - 1);
    expect(p.ran(""), &format!("0 3 6 9 .\n10 6 2 .\n.\n.\n.\n{ends}"));
}

#[test]
fn lists_of_bools_as_bytes() {
    let mut p = Prog::new();
    let bools = p.list(BOOL);
    let repeat = |v: Expr, n: i128| call(F::ListRepeat, vec![e(E::ListLit(vec![v]), bools), int(n)], bools);
    let mut main = Body::new("main", &[], UNIT);
    let xs = main.set("xs", repeat(boolean(true), 4));
    let i = main.local("i", INT);
    let at = |i: Expr| index(xs.clone(), i, BOOL);
    let even = bin(B::Eq, bin(B::Mod, i.clone(), int(2)), int(0));
    main.add(for_(&i, int(0), int(4), 1, vec![assign(at(i.clone()), even)]));
    main.add(assign(at(int(-1)), boolean(true)));
    main.add(say(vec![at(int(0)), at(int(1)), at(int(-1)), e(E::Unary(UnOp::Not, bx(at(int(3)))), BOOL)]));
    main.add(show(call(F::ListLen, vec![xs.clone()], INT)));
    // This one is also used as a list.
    let ys = main.set("ys", repeat(boolean(false), 2));
    main.add(run(call(F::ListPush, vec![ys.clone(), boolean(true)], UNIT)));
    main.add(show(index(ys, int(2), BOOL)));
    let j = main.local("j", INT);
    main.add(for_(&j, int(0), int(9), 1, vec![assign(at(j.clone()), boolean(false))]));
    let p = p.finish(main);
    let code = p.compile(false).code;
    assert!(code.contains("const xs = $bytes(true, 4);") && code.contains("const ys = $listRepeat([false], 2);"), "{code}");
    let ran = p.ran("");
    assert_eq!((ran.out.as_str(), ran.code), ("truefalsetruefalse\n4\ntrue\n", 101));
    assert_eq!(ran.err, "panic: index out of range: index 4, length 4\n  at test.wr:1\n");
}

#[test]
fn ranges_of_the_whole_program() {
    let mut p = Prog::new();
    let list = p.list(FLOAT);
    // Only called with positions of a list.
    let mut get = Body::new("get", &[("xs", list), ("i", INT)], FLOAT);
    let (xs, i) = (e(E::Local(LocalId(0)), list), e(E::Local(LocalId(1)), INT));
    let next = bin(B::Add, i.clone(), int(1));
    get.add(ret(bin(B::Add, index(xs.clone(), i, FLOAT), index(xs, next, FLOAT))));
    let get = p.func(get);
    // Calls itself with ever smaller numbers.
    let mut down = Body::new("down", &[("n", INT)], INT);
    let n = e(E::Local(LocalId(0)), INT);
    let me = FuncId(1);
    let rest = e(E::Call(me, vec![bin(B::Sub, n.clone(), int(1))]), INT);
    down.add(s(S::If(bin(B::Lt, n.clone(), int(-9)), vec![ret(n.clone())], vec![])));
    down.add(ret(rest));
    assert_eq!(p.func(down), me);
    let mut main = Body::new("main", &[], UNIT);
    let xs = main.set("xs", e(E::ListLit(vec![float(1.5), float(2.5), float(4.0)]), list));
    let i = main.local("i", INT);
    let value = e(E::Call(get, vec![xs, i.clone()]), FLOAT);
    main.add(for_(&i, int(0), int(2), 1, vec![show(value)]));
    main.add(show(e(E::Call(me, vec![int(3)]), INT)));
    let p = p.finish(main);
    let code = p.compile(false).code;
    assert!(code.contains("return (xs[i] ?? $at(xs, i, 1)) + (xs[i + 1] ?? $at(xs, i + 1, 1));"), "{code}");
    assert!(code.contains("return down($int(n - 1, 1));"), "{code}");
    expect(p.ran(""), "4.0\n6.5\n-10\n");
}

#[test]
fn input_and_files() {
    let mut p = Prog::new();
    let maybe = p.ty(Type::Optional(STR));
    let names = p.list(STR);
    let maybe_names = p.ty(Type::Optional(names));
    let mut main = Body::new("main", &[], UNIT);
    let line = main.local("line", maybe);
    let some = e(E::Unwrap { expr: bx(line.clone()), checked: false }, STR);
    let n = main.set("n", int(0));
    let read = || call(F::ReadLine, vec![boolean(false)], maybe);
    main.add(s(S::Loop {
        cond: boolean(true),
        body: vec![
            let_(&line, read()),
            s(S::If(e(E::IsNone(bx(line.clone())), BOOL), vec![s(S::Break)], vec![])),
            s(S::OpAssign(n.clone(), B::Add, call(F::StrLen, vec![some.clone()], INT))),
            s(S::If(bin(B::Lt, call(F::StrLen, vec![some.clone()], INT), int(9)), vec![say(vec![text("<"), some, text(">")])], vec![])),
        ],
        step: vec![],
    }));
    main.add(show(n));
    main.add(show(e(E::IsNone(bx(read())), BOOL)));
    let args = call(F::Args, vec![], names);
    main.add(show(call(F::StrJoin, vec![text("|"), args], STR)));
    let dir = std::env::temp_dir().join(format!("wear-js-dir-{}", std::process::id()));
    let path = |n: &str| text(dir.join(n).to_str().unwrap());
    let write = |t: &str, how| call(F::WriteFile, vec![path("a.txt"), text(t), int(how)], BOOL);
    let list = |v: Expr| call(F::StrJoin, vec![text(","), e(E::Unwrap { expr: bx(v), checked: true }, names)], STR);
    main.add(show(write("x", 0)));
    main.add(show(call(F::FileError, vec![], INT)));
    main.add(show(call(F::MakeDir, vec![path("")], BOOL)));
    main.add(show(write("one\u{e9}", 0)));
    main.add(show(write("\ntwo", 1)));
    main.add(show(write("three", 2)));
    main.add(show(call(F::FileError, vec![], INT)));
    main.add(show(e(E::Unwrap { expr: bx(call(F::ReadFile, vec![path("a.txt")], maybe)), checked: true }, STR)));
    main.add(show(list(call(F::ListDir, vec![path("")], maybe_names))));
    main.add(show(call(F::RemoveFile, vec![path("a.txt")], BOOL)));
    main.add(show(call(F::FileExists, vec![path("a.txt")], BOOL)));
    main.add(show(e(E::IsNone(bx(call(F::ReadFile, vec![path("a.txt")], maybe))), BOOL)));
    main.add(run(call(F::Exit, vec![int(3)], UNIT)));
    main.add(show(text("never")));
    let long = "z\u{e9}".repeat(100_000);
    let input = format!("one\r\n\n{long}\n\u{1f600}!\nlast");
    let ran = node_with(&p.finish(main).compile(false).code, &input);
    let _ = std::fs::remove_dir_all(&dir);
    let want = "<one>\n<>\n<\u{1f600}!>\n<last>\n200009\ntrue\none|two \u{1f600}\nfalse\n2\ntrue\ntrue\ntrue\nfalse\n17\none\u{e9}\ntwo\na.txt\ntrue\nfalse\ntrue\n";
    assert_eq!((ran.out.as_str(), ran.err.as_str(), ran.code), (want, "", 3));
}

/// Without the module `process` the output goes to the host's function or to the console.
#[test]
fn output_in_browsers() {
    let mut p = Prog::new();
    p.p.any_closure_raises = false;
    let mut main = Body::new("main", &[], UNIT);
    main.add(s(S::Print { parts: vec![text("a")], stderr: false }));
    main.add(s(S::Print { parts: vec![text("b\nc")], stderr: false }));
    main.add(show(index(e(E::ListLit(vec![int(1)]), p.list(INT)), int(5), INT)));
    let code = p.finish(main).compile(false).code;
    let path = std::env::temp_dir().join(format!("wear-js-browser-{}.mjs", std::process::id()));
    std::fs::write(&path, code).unwrap();
    let ran = node(&format!(
        "const real = process.stdout; globalThis.process = undefined; globalThis.__wear_exit = (c) => console.log('exit', c);\nawait import({:?});",
        url(&path)
    ));
    let _ = std::fs::remove_file(&path);
    assert_eq!(ran.out, "ab\nc\nexit 101\n");
    assert_eq!(ran.err, "panic: index out of range: index 5, length 1\n  at test.wr:1\n");
}
