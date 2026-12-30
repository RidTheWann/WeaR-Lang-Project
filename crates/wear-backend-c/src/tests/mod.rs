//! Programs in typed IR, compiled with clang (also with sanitizers) and gcc.

mod build;
mod host;
mod memory;

use crate::CTarget;
use build::*;
use wear_ir::*;

fn n(v: V) -> Expr {
    v.e()
}

#[test]
fn numbers_and_text() {
    let mut b = B::new();
    let ints = b.list(INT);
    b.main(|f| {
        let x = f.mutable("x", INT);
        let i = f.var("i", INT);
        let s = f.mutable("s", STR);
        let xs = f.var("xs", ints);
        vec![
            let_(x, int(7)),
            print(vec![text("x="), n(x), text(" "), ex(ExprKind::Float(0.1), FLOAT), text(" "), ex(ExprKind::Bool(true), BOOL)]),
            op(n(x), BinOp::Mul, int(-3)),
            print(vec![n(x), text(" "), bin(BinOp::FloorDiv, n(x), int(4)), text(" "), bin(BinOp::Mod, n(x), int(4))]),
            let_(s, text("a?\"\\é\0b")),
            for_(i, int(0), int(5), 2, vec![append(n(s), concat(vec![show(n(i)), text(",")]))]),
            for_(i, int(3), int(0), -1, vec![append(n(s), show(n(i)))]),
            print(vec![n(s), text(" "), bi(Builtin::StrLen, vec![n(s)], INT)]),
            append(n(s), concat(vec![text("<"), n(s), text(">")])),
            append(n(s), n(s)),
            print(vec![n(s)]),
            let_(xs, list_of(ints, (1..=5).map(int).collect())),
            print(vec![
                bi(Builtin::ListLen, vec![n(xs)], INT),
                text(" "),
                ex(ExprKind::Index { list: Box::new(n(xs)), index: Box::new(int(-1)), unchecked: false }, INT),
            ]),
        ]
    });
    let t = "a?\"\\é\0b0,2,4,321";
    let once = format!("{t}<{t}>");
    b.expect(&format!("x=7 0.1 true\n-21 -6 3\n{t} 16\n{once}{once}\n5 5\n"));
}

#[test]
fn string_comparison_and_slicing() {
    let mut b = B::new();
    let strs = b.list(STR);
    b.main(|f| {
        let (s, parts) = (f.var("s", STR), f.var("parts", strs));
        vec![
            let_(s, concat(vec![text("héllo"), text(" "), text("wörld")])),
            print(vec![
                bi(Builtin::StrEq, vec![n(s), text("héllo wörld")], BOOL),
                bi(Builtin::StrEq, vec![n(s), n(s)], BOOL),
                bi(Builtin::StrCmp, vec![text("a"), text("b")], INT),
            ]),
            print(vec![bi(Builtin::StrSlice, vec![n(s), int(1), int(-3)], STR), bi(Builtin::StrIndex, vec![n(s), int(1)], STR)]),
            let_(parts, bi(Builtin::StrSplit, vec![n(s), text(" ")], strs)),
            print(vec![bi(Builtin::StrJoin, vec![text("-"), n(parts)], STR), bi(Builtin::ListLen, vec![n(parts)], INT)]),
        ]
    });
    b.expect("truetrue-1\néllo wöé\nhéllo-wörld2\n");
}

#[test]
fn conditions_with_statements_inside() {
    let mut b = B::new();
    let noisy = b.func("noisy", &[("s", STR)], STR, false, |_, p| {
        vec![print(vec![text("noisy "), n(p[0])]), ret(concat(vec![n(p[0]), text("!")]))]
    });
    let call = |b: &B, s: &str| b.call(noisy, vec![text(s)]);
    let eq = |a: Expr, s: &str| bi(Builtin::StrEq, vec![a, text(s)], BOOL);
    let body: Block = {
        let mut f = F { locals: vec![] };
        let i = f.mutable("i", INT);
        let t = f.var("t", STR);
        let cond = |c: Expr, a: Expr, z: Expr| {
            let ty = a.ty;
            ex(ExprKind::Cond(Box::new(c), Box::new(a), Box::new(z)), ty)
        };
        let and = |a: Expr, z: Expr| ex(ExprKind::And(Box::new(a), Box::new(z)), BOOL);
        let or = |a: Expr, z: Expr| ex(ExprKind::Or(Box::new(a), Box::new(z)), BOOL);
        let block = vec![
            let_(i, int(0)),
            while_(
                and(bin(BinOp::Lt, n(i), int(3)), eq(call(&b, "loop"), "loop!")),
                vec![op(n(i), BinOp::Add, int(1)), if_(bin(BinOp::Eq, n(i), int(2)), vec![st(StmtKind::Break)], vec![])],
            ),
            let_(t, cond(or(eq(call(&b, "a"), "b"), eq(call(&b, "b"), "b!")), call(&b, "yes"), text("no"))),
            print(vec![n(t), cond(bin(BinOp::Gt, n(i), int(9)), text("big"), n(t))]),
            if_(
                bin(BinOp::Eq, n(i), int(7)),
                vec![print(vec![text("7")])],
                vec![if_(eq(call(&b, "elif"), "x"), vec![print(vec![text("x")])], vec![print(vec![text("else")])])],
            ),
        ];
        b.p.funcs[0].locals = f.locals;
        block
    };
    b.p.funcs[0].body = body;
    b.expect("noisy loop\nnoisy loop\nnoisy a\nnoisy b\nnoisy yes\nyes!yes!\nnoisy elif\nelse\n");
}

#[test]
fn virtual_methods() {
    let mut b = B::new();
    let shape = b.class("Shape", None, &[("name", STR)]);
    let square = b.class("Square", Some(shape), &[("side", FLOAT)]);
    let circle = b.class("Circle", Some(shape), &[("r", FLOAT)]);
    let get = |b: &B, e: Expr, name: &str| b.get(e, name);
    let area0 = b.func("Shape.area", &[("self", shape)], FLOAT, false, |_, _| vec![ret(ex(ExprKind::Float(0.0), FLOAT))]);
    let down = |e: Expr, t: TypeId| ex(ExprKind::Downcast(Box::new(e)), t);
    let side = get(&b, V(LocalId(0), square).e(), "side");
    let area1 = b.func("Square.area", &[("self", square)], FLOAT, false, |_, _| vec![ret(bin(BinOp::Mul, side.clone(), side))]);
    let slot = b.slot(shape, &[], FLOAT, false, &[(shape, area0), (square, area1)]);
    let shapes = b.list(shape);
    let mut f = F { locals: vec![] };
    let (xs, i, x) = (f.var("xs", shapes), f.var("i", INT), f.var("x", shape));
    let sq = b.create(&mut f, square, vec![("name", text("square")), ("side", ex(ExprKind::Float(1.5), FLOAT))]);
    let ci = b.create(&mut f, circle, vec![("name", concat(vec![text("cir"), text("cle")])), ("r", ex(ExprKind::Float(1.0), FLOAT))]);
    let is = |t: TypeId, b: &B| ex(ExprKind::IsInstance(Box::new(x.e()), b.class_id(t)), BOOL);
    b.p.funcs[0].body = vec![
        let_(xs, list_of(shapes, vec![up(sq, shape), up(ci, shape)])),
        for_(
            i,
            int(0),
            bi(Builtin::ListLen, vec![xs.e()], INT),
            1,
            vec![
                let_(x, b.at(xs.e(), i.e())),
                print(vec![
                    b.get(x.e(), "name"),
                    text(" "),
                    ex(ExprKind::CallVirtual(slot, vec![x.e()]), FLOAT),
                    text(" "),
                    is(square, &b),
                    is(shape, &b),
                    text(" "),
                    bi(Builtin::ClassName, vec![x.e()], STR),
                ]),
                if_(is(square, &b), vec![print(vec![b.get(down(x.e(), square), "side")])], vec![]),
            ],
        ),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("square 2.25 truetrue Square\n1.5\ncircle 0.0 falsetrue Circle\n");
}

#[test]
fn closures_share_boxes() {
    let mut b = B::new();
    let fun = b.func_ty(&[INT], INT);
    let twice = b.func("twice", &[("x", INT)], INT, false, |_, p| vec![ret(add(p[0].e(), p[0].e()))]);
    let code = b.closure("lambda", &[("x", INT)], &[("total", INT, true), ("name", STR, false)], INT, |_, p, c| {
        vec![
            op(c[0].e(), BinOp::Add, p[0].e()),
            print(vec![c[1].e(), text(" "), c[0].e()]),
            ret(c[0].e()),
        ]
    });
    let apply = b.func("apply", &[("f", fun), ("x", INT)], INT, false, |_, p| {
        vec![ret(ex(ExprKind::CallClosure(Box::new(p[0].e()), vec![p[1].e()]), INT))]
    });
    let mut f = F { locals: vec![] };
    let (total, name, g) = (f.boxed("total", INT), f.var("name", STR), f.var("g", fun));
    let make = ex(ExprKind::Closure { func: code, captures: vec![total.0, name.0] }, fun);
    b.p.funcs[0].body = vec![
        let_(total, int(100)),
        let_(name, concat(vec![text("sum"), show(total.e())])),
        let_(g, make),
        run(b.call(apply, vec![g.e(), int(5)])),
        op(total.e(), BinOp::Add, int(1)),
        print(vec![b.call(apply, vec![g.e(), int(10)]), text(" "), total.e()]),
        print(vec![b.call(apply, vec![ex(ExprKind::FuncRef(twice), fun), int(21)])]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("sum100 105\nsum100 116\n116 116\n42\n");
}

#[test]
fn dicts_and_sets() {
    let mut b = B::new();
    let counts = b.dict(STR, INT);
    let opt_int = b.opt(INT);
    let words = b.list(STR);
    let numbers = b.ty(Type::Set(INT));
    let mut f = F { locals: vec![] };
    let (d, ws, i, w, p, s) = (
        f.var("d", counts),
        f.var("ws", words),
        f.var("i", INT),
        f.var("w", STR),
        f.mutable("p", INT),
        f.var("s", numbers),
    );
    let seen = f.var("seen", opt_int);
    let next = |f: V, p: V| bi(Builtin::DictNext, vec![f.e(), p.e()], INT);
    let dump = |d: V, p: V| {
        vec![
            set(p.e(), next(d, p)),
            while_(
                bin(BinOp::Ge, p.e(), int(0)),
                vec![
                    st(StmtKind::Print {
                        parts: vec![
                            bi(Builtin::DictKeyAt, vec![d.e(), p.e()], STR),
                            text("="),
                            bi(Builtin::DictValueAt, vec![d.e(), p.e()], INT),
                            text(" "),
                        ],
                        stderr: false,
                    }),
                    op(p.e(), BinOp::Add, int(1)),
                    set(p.e(), next(d, p)),
                ],
            ),
            print(vec![bi(Builtin::DictLen, vec![d.e()], INT)]),
        ]
    };
    let list: Vec<Expr> = "the cat and the dog and the end".split(' ').map(text).collect();
    let mut body = vec![
        let_(d, ex(ExprKind::DictLit(vec![(text("zero"), int(0))]), counts)),
        let_(ws, list_of(words, list)),
        for_(
            i,
            int(0),
            bi(Builtin::ListLen, vec![ws.e()], INT),
            1,
            vec![
                let_(w, b.at(ws.e(), i.e())),
                let_(seen, bi(Builtin::DictGet, vec![d.e(), w.e()], opt_int)),
                set(
                    b.at(d.e(), w.e()),
                    ex(
                        ExprKind::Cond(Box::new(is_none(seen.e())), Box::new(int(1)), Box::new(add(b.unwrap(seen.e()), int(1)))),
                        INT,
                    ),
                ),
            ],
        ),
        let_(p, int(0)),
    ];
    body.extend(dump(d, p));
    body.push(print(vec![
        bi(Builtin::DictRemove, vec![d.e(), text("cat")], BOOL),
        bi(Builtin::DictRemove, vec![d.e(), text("cow")], BOOL),
        bi(Builtin::DictHas, vec![d.e(), text("dog")], BOOL),
    ]));
    body.push(op(b.at(d.e(), text("dog")), BinOp::Add, int(40)));
    body.push(set(p.e(), int(0)));
    body.extend(dump(d, p));
    // Enough entries for the index, with removals in between.
    body.push(let_(s, ex(ExprKind::SetLit(vec![]), numbers)));
    body.push(for_(i, int(0), int(2000), 1, vec![
        run(bi(Builtin::SetAdd, vec![s.e(), bin(BinOp::Mul, i.e(), int(7))], UNIT)),
        if_(
            bin(BinOp::Eq, bin(BinOp::Mod, i.e(), int(3)), int(0)),
            vec![run(bi(Builtin::SetRemove, vec![s.e(), bin(BinOp::Mul, bin(BinOp::FloorDiv, i.e(), int(2)), int(7))], BOOL))],
            vec![],
        ),
    ]));
    let has = |k: i128| bi(Builtin::SetHas, vec![s.e(), int(k)], BOOL);
    body.push(print(vec![bi(Builtin::SetLen, vec![s.e()], INT), has(7 * 1999), has(7 * 999), has(8), has(7)]));
    b.p.funcs[0].body = body;
    b.p.funcs[0].locals = f.locals;
    // i % 3 == 0 removes i / 2, always present: 667 values.
    b.expect("zero=0 the=3 cat=1 and=2 dog=1 end=1 6\ntruefalsetrue\nzero=0 the=3 and=2 dog=41 end=1 5\n1333truefalsefalsefalse\n");
}

#[test]
fn panics_have_a_position() {
    let mut b = B::new();
    let ints = b.list(INT);
    b.main(|f| {
        let (xs, i) = (f.var("xs", ints), f.mutable("i", INT));
        let mut bad = ex(ExprKind::Index { list: Box::new(xs.e()), index: Box::new(i.e()), unchecked: false }, INT);
        bad.span.lo = 10;
        vec![
            let_(xs, list_of(ints, vec![int(1), int(2)])),
            let_(i, int(2)),
            print(vec![text("before")]),
            print(vec![text("never "), bad]),
        ]
    });
    b.expect_exit("before\n", "panic: index out of range: index 2, length 2\n  at test.wr:2\n", 101);
}

#[test]
fn division_and_shift_panics() {
    for (op, right, message) in [
        (BinOp::FloorDiv, 0, "panic: integer division by zero"),
        (BinOp::Mod, 0, "panic: integer division by zero"),
        (BinOp::Shl, -1, "panic: negative shift count"),
    ] {
        let mut b = B::new();
        b.main(|f| {
            let i = f.mutable("i", INT);
            vec![let_(i, int(right)), print(vec![bin(op, int(5), i.e())])]
        });
        b.expect_exit("", message, 101);
    }
}

#[test]
fn overflow_wraps_in_release_and_panics_in_debug() {
    let mut b = B::new();
    let i8t = b.ty(Type::Int(IntKind::I8));
    b.main(|f| {
        let (i, j) = (f.mutable("i", INT), f.mutable("j", i8t));
        vec![
            let_(j, ex(ExprKind::Int(100), i8t)),
            let_(i, int(i64::MAX as i128)),
            print(vec![bin(BinOp::Shl, int(1), int(70)), bin(BinOp::Shr, int(-9), int(70)), bin(BinOp::Shr, int(-9), int(1))]),
            op(j.e(), BinOp::Add, ex(ExprKind::Int(100), i8t)),
            op(i.e(), BinOp::Add, int(1)),
            print(vec![i.e(), text(" "), ex(ExprKind::Cast(Box::new(j.e())), INT)]),
        ]
    });
    let out = b.emit(CTarget::Native, false, false);
    let got = compile_and_run(&out.source, "gcc", &["-O2"]);
    assert_eq!(got, ("0-1-5\n-9223372036854775808 -56\n".into(), String::new(), 0));
    let out = b.emit(CTarget::Native, true, false);
    let got = compile_and_run(&out.source, "gcc", &["-O2"]);
    assert_eq!((got.0.as_str(), got.2), ("0-1-5\n", 101));
    assert!(got.1.starts_with("panic: integer overflow\n"), "{}", got.1);
}

#[test]
fn globals_are_checked() {
    let mut b = B::new();
    let c = b.class("C", None, &[("x", INT)]);
    let ints = b.list(INT);
    let g = b.global("current", c, true);
    let xs = b.global("items", ints, false);
    let show_it = b.func("show", &[], UNIT, false, |_, _| vec![]);
    let x = b.get(g.clone(), "x");
    b.p.funcs[show_it.0 as usize].body =
        vec![run(bi(Builtin::ListPush, vec![xs.clone(), int(4)], UNIT)), print(vec![bi(Builtin::ListLen, vec![xs], INT), x])];
    let mut f = F { locals: vec![] };
    let make = b.create(&mut f, c, vec![("x", int(5))]);
    b.p.funcs[0].locals = f.locals;
    b.p.funcs[0].body = vec![set(g, make), run(b.call(show_it, vec![]))];
    b.expect("15\n");
    b.p.funcs[0].body = vec![run(b.call(show_it, vec![]))];
    b.expect_exit("", "panic: global 'current' used before it was initialised\n", 101);
}
