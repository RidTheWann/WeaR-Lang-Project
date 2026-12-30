//! Ownership: every program runs under AddressSanitizer with leak detection.

use super::build::*;
use crate::CTarget;
use wear_ir::*;

/// Class with a name, whose constructor makes a fresh string.
fn thing(b: &mut B) -> (TypeId, FuncId) {
    let c = b.class("Thing", None, &[("name", STR)]);
    let make = b.declare("thing", &[("name", STR)], c, false);
    let mut f = F { locals: b.p.funcs[make.0 as usize].locals.clone() };
    let name = concat(vec![text("<"), V(LocalId(0), STR).e(), text(">")]);
    let e = b.create(&mut f, c, vec![("name", name)]);
    b.p.funcs[make.0 as usize].locals = f.locals;
    b.p.funcs[make.0 as usize].body = vec![ret(e)];
    (c, make)
}

#[test]
fn linked_list() {
    let mut b = B::new();
    let node = b.class("Node", None, &[("value", INT)]);
    let next = b.opt(node);
    b.field(node, "next", next);
    let mut f = F { locals: vec![] };
    let (head, cur, i, sum) = (f.mutable("head", next), f.mutable("cur", next), f.var("i", INT), f.mutable("sum", INT));
    let make = b.create(&mut f, node, vec![("value", i.e()), ("next", head.e())]);
    b.p.funcs[0].body = vec![
        let_(head, none(next)),
        // Long enough to overflow the C stack if releasing recursed.
        for_(i, int(0), int(1_000_000), 1, vec![set(head.e(), some(make, next))]),
        let_(cur, head.e()),
        let_(sum, int(0)),
        while_(
            not(is_none(cur.e())),
            vec![
                op(sum.e(), BinOp::Add, b.get(b.unwrap(cur.e()), "value")),
                set(cur.e(), b.get(b.unwrap(cur.e()), "next")),
            ],
        ),
        print(vec![sum.e()]),
        // Dropping the list from the front, while walking it.
        while_(not(is_none(head.e())), vec![set(head.e(), b.get(b.unwrap(head.e()), "next"))]),
        print(vec![is_none(head.e())]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("499999500000\ntrue\n");
}

#[test]
fn argument_outlives_its_field() {
    let mut b = B::new();
    let (c, make) = thing(&mut b);
    let holder = b.class("Holder", None, &[("item", c)]);
    // Replaces h.item and then still uses the old one.
    let swap = b.declare("swap", &[("h", holder), ("old", c)], STR, false);
    let (h, old) = (V(LocalId(0), holder), V(LocalId(1), c));
    b.p.funcs[swap.0 as usize].body =
        vec![set(b.get(h.e(), "item"), b.call(make, vec![text("new")])), ret(b.get(old.e(), "name"))];
    let mut f = F { locals: vec![] };
    let h = f.var("h", holder);
    let item = f.var("item", c);
    let new = b.create(&mut f, holder, vec![("item", b.call(make, vec![text("first")]))]);
    b.p.funcs[0].body = vec![
        let_(h, new),
        print(vec![b.call(swap, vec![h.e(), b.get(h.e(), "item")])]),
        // A local that borrows from the field.
        let_(item, b.get(h.e(), "item")),
        print(vec![b.call(swap, vec![h.e(), item.e()]), b.get(item.e(), "name")]),
        set(b.get(h.e(), "item"), b.get(h.e(), "item")),
        print(vec![b.get(b.get(h.e(), "item"), "name")]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("<first>\n<new><new>\n<new>\n");
}

#[test]
fn list_changes_while_an_element_is_in_use() {
    let mut b = B::new();
    let strs = b.list(STR);
    let ints = b.list(INT);
    let grow = b.func("grow", &[("xs", strs)], STR, false, |f, p| {
        let i = f.var("i", INT);
        vec![
            for_(i, int(0), int(50), 1, vec![run(bi(Builtin::ListPush, vec![p[0].e(), show(i.e())], UNIT))]),
            ret(concat(vec![text("len "), show(bi(Builtin::ListLen, vec![p[0].e()], INT))])),
        ]
    });
    let clear = b.func("clear", &[("xs", strs), ("first", STR)], STR, false, |_, p| {
        vec![run(bi(Builtin::ListClear, vec![p[0].e()], UNIT)), ret(concat(vec![p[1].e(), text("?")]))]
    });
    let grow_ints = b.func("grow_ints", &[("xs", ints)], INT, false, |f, p| {
        let i = f.var("i", INT);
        vec![for_(i, int(0), int(50), 1, vec![run(bi(Builtin::ListPush, vec![p[0].e(), i.e()], UNIT))]), ret(int(5))]
    });
    let mut f = F { locals: vec![] };
    let (xs, ys) = (f.mutable("xs", strs), f.var("ys", ints));
    b.p.funcs[0].body = vec![
        let_(xs, list_of(strs, vec![show(int(1000)), concat(vec![text("a"), text("b")])])),
        set(b.at(xs.e(), int(0)), b.call(grow, vec![xs.e()])),
        append(b.at(xs.e(), int(1)), b.call(grow, vec![xs.e()])),
        print(vec![b.at(xs.e(), int(0)), text(" "), b.at(xs.e(), int(1))]),
        print(vec![b.call(clear, vec![xs.e(), b.at(xs.e(), int(0))]), bi(Builtin::ListLen, vec![xs.e()], INT)]),
        let_(ys, list_of(ints, vec![int(1), int(2)])),
        op(b.at(ys.e(), int(1)), BinOp::Add, b.call(grow_ints, vec![ys.e()])),
        print(vec![b.at(ys.e(), int(1))]),
        run(bi(Builtin::ListPush, vec![xs.e(), text("z")], UNIT)),
        run(bi(Builtin::ListPush, vec![xs.e(), b.at(xs.e(), int(0))], UNIT)),
        run(bi(Builtin::ListExtend, vec![xs.e(), xs.e()], UNIT)),
        print(vec![bi(Builtin::StrJoin, vec![text(","), xs.e()], STR), bi(Builtin::ListPop, vec![xs.e()], STR)]),
        set(xs.e(), bi(Builtin::ListSlice, vec![xs.e(), int(1), int(3)], strs)),
        print(vec![bi(Builtin::ListLen, vec![xs.e()], INT)]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("len 52 ablen 102\nlen 52?0\n7\nz,z,z,zz\n2\n");
}

#[test]
fn errors_release_everything_on_the_way() {
    let mut b = B::new();
    let error = b.error;
    let sub = b.class("SubError", Some(error), &[]);
    let (c, make) = thing(&mut b);
    let fail = b.declare("fail", &[("n", INT)], c, true);
    let mut f = F { locals: b.p.funcs[fail.0 as usize].locals.clone() };
    let k = V(LocalId(0), INT);
    let raise = b.raise(&mut f, sub, concat(vec![text("bad "), show(k.e())]));
    b.p.funcs[fail.0 as usize].body =
        vec![if_(bin(BinOp::Gt, k.e(), int(1)), vec![raise], vec![]), ret(b.call(make, vec![show(k.e())]))];
    b.p.funcs[fail.0 as usize].locals = f.locals;
    let join = b.func("join", &[("a", STR), ("b", c), ("c", c)], STR, false, |_, p| {
        vec![ret(concat(vec![p[0].e(), text("+")]))]
    });
    let things = b.list(c);
    let mut f = F { locals: vec![] };
    let (i, t, xs, e) = (f.var("i", INT), f.var("t", c), f.var("xs", things), f.var("e", sub));
    let sub_id = b.class_id(sub);
    let body = vec![
        let_(t, b.call(make, vec![text("live")])),
        // The third argument fails while two temporaries wait.
        print(vec![b.call(join, vec![show(i.e()), b.call(fail, vec![int(0)]), b.call(fail, vec![i.e()])])]),
        let_(xs, list_of(things, vec![b.call(fail, vec![int(0)]), b.call(fail, vec![add(i.e(), int(1))])])),
        print(vec![text("len "), bi(Builtin::ListLen, vec![xs.e()], INT), b.get(t.e(), "name")]),
    ];
    b.p.funcs[0].body = vec![for_(
        i,
        int(0),
        int(4),
        1,
        vec![try_(
            body,
            vec![Catch { class: sub_id, var: Some(e.0), body: vec![print(vec![text("caught "), b.get(e.e(), "message")])] }],
            None,
        )],
    )];
    b.p.funcs[0].locals = f.locals;
    b.expect("0+\nlen 2<live>\n1+\ncaught bad 2\ncaught bad 2\ncaught bad 3\n");
}

#[test]
fn finally_runs_on_every_way_out() {
    let mut b = B::new();
    let error = b.error;
    let error_id = b.class_id(error);
    // mode 0: fall through, 1: return, 2: break, 3: continue, 4: raise, 5: raise in the catch block
    let work = b.declare("work", &[("mode", INT)], STR, true);
    let mut f = F { locals: b.p.funcs[work.0 as usize].locals.clone() };
    let mode = V(LocalId(0), INT);
    let (i, s) = (f.var("i", INT), f.var("s", STR));
    let raise1 = b.raise(&mut f, error, concat(vec![text("oops"), show(mode.e())]));
    let raise2 = b.raise(&mut f, error, text("again"));
    let is = |k: i128| bin(BinOp::Eq, mode.e(), int(k));
    let body = vec![
        let_(s, concat(vec![text("s"), show(i.e())])),
        if_(is(1), vec![ret(concat(vec![s.e(), text(" returned")]))], vec![]),
        if_(is(2), vec![st(StmtKind::Break)], vec![]),
        if_(is(3), vec![st(StmtKind::Continue)], vec![]),
        if_(bin(BinOp::Ge, mode.e(), int(4)), vec![raise1], vec![]),
        print(vec![text("end of body")]),
    ];
    let catches =
        vec![Catch { class: error_id, var: None, body: vec![print(vec![text("caught")]), if_(is(5), vec![raise2], vec![])] }];
    b.p.funcs[work.0 as usize].body = vec![
        for_(
            i,
            int(0),
            int(2),
            1,
            vec![try_(body, catches, Some(vec![print(vec![text("finally "), i.e()])])), print(vec![text("after")])],
        ),
        ret(concat(vec![text("done "), show(mode.e())])),
    ];
    b.p.funcs[work.0 as usize].locals = f.locals;
    let mut f = F { locals: vec![] };
    let (m, e) = (f.var("m", INT), f.var("e", error));
    b.p.funcs[0].body = vec![for_(
        m,
        int(0),
        int(6),
        1,
        vec![try_(
            vec![print(vec![text("-> "), b.call(work, vec![m.e()])])],
            vec![Catch { class: error_id, var: Some(e.0), body: vec![print(vec![text("escaped "), b.get(e.e(), "message")])] }],
            None,
        )],
    )];
    b.p.funcs[0].locals = f.locals;
    b.expect(
        "end of body\nfinally 0\nafter\nend of body\nfinally 1\nafter\n-> done 0\n\
         finally 0\n-> s0 returned\n\
         finally 0\n-> done 2\n\
         finally 0\nfinally 1\n-> done 3\n\
         caught\nfinally 0\nafter\ncaught\nfinally 1\nafter\n-> done 4\n\
         caught\nfinally 0\nescaped again\n",
    );
}

#[test]
fn enum_trees() {
    let mut b = B::new();
    let id = EnumId(0);
    let tree = b.ty(Type::Enum(id));
    let field = |n: &str, t| Field { name: n.into(), ty: t };
    b.p.enums.push(Enum {
        name: "Tree".into(),
        symbol: "Tree".into(),
        variants: vec![
            Variant { name: "Leaf".into(), fields: vec![] },
            Variant { name: "Node".into(), fields: vec![field("left", tree), field("label", STR), field("right", tree)] },
        ],
    });
    let leaf = || ex(ExprKind::EnumLit(id, 0, vec![]), tree);
    let build = b.declare("build", &[("n", INT)], tree, false);
    let k = V(LocalId(0), INT);
    let less = || bin(BinOp::Sub, k.e(), int(1));
    let node = ex(
        ExprKind::EnumLit(id, 1, vec![b.call(build, vec![less()]), show(k.e()), b.call(build, vec![less()])]),
        tree,
    );
    b.p.funcs[build.0 as usize].body = vec![if_(bin(BinOp::Eq, k.e(), int(0)), vec![ret(leaf())], vec![]), ret(node)];
    let walk = b.declare("walk", &[("t", tree)], STR, false);
    let t = V(LocalId(0), tree);
    let part = |i: u32, ty| ex(ExprKind::EnumField(Box::new(t.e()), 1, i), ty);
    b.p.funcs[walk.0 as usize].body = vec![
        if_(bin(BinOp::Eq, ex(ExprKind::EnumTag(Box::new(t.e())), INT), int(0)), vec![ret(text("."))], vec![]),
        ret(concat(vec![b.call(walk, vec![part(0, tree)]), part(1, STR), b.call(walk, vec![part(2, tree)])])),
    ];
    let mut f = F { locals: vec![] };
    let x = f.mutable("x", tree);
    b.p.funcs[0].body = vec![
        let_(x, b.call(build, vec![int(3)])),
        print(vec![b.call(walk, vec![x.e()])]),
        set(x.e(), ex(ExprKind::EnumField(Box::new(x.e()), 1, 0), tree)),
        print(vec![b.call(walk, vec![x.e()])]),
        print(vec![b.call(walk, vec![b.call(build, vec![int(1)])])]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect(".1.2.1.3.1.2.1.\n.1.2.1.\n.1.\n");
}

#[test]
fn struct_values_are_copied() {
    let mut b = B::new();
    let p = b.structure("P", &[("name", STR), ("x", INT)]);
    let ps = b.list(p);
    let pair = b.ty(Type::Tuple(vec![p, STR]));
    let opt = b.opt(p);
    let rename = b.declare("P.rename", &[("self", p), ("suffix", STR), ("ps", ps)], INT, false);
    b.p.funcs[rename.0 as usize].self_inout = true;
    b.mutate_param(rename, 0);
    let (me, suffix, list) = (V(LocalId(0), p), V(LocalId(1), STR), V(LocalId(2), ps));
    b.p.funcs[rename.0 as usize].body = vec![
        run(bi(Builtin::ListPush, vec![list.e(), me.e()], UNIT)),
        append(b.get(me.e(), "name"), suffix.e()),
        op(b.get(me.e(), "x"), BinOp::Add, int(1)),
        ret(b.get(me.e(), "x")),
    ];
    let mut f = F { locals: vec![] };
    let (a, c, xs, t, o, i) =
        (f.mutable("a", p), f.var("c", p), f.var("xs", ps), f.var("t", pair), f.var("o", opt), f.var("i", INT));
    let new = ex(ExprKind::StructLit(StructId(0), vec![concat(vec![text("p"), text("q")]), int(1)]), p);
    let elem = |b: &B, i: i128| b.at(xs.e(), int(i));
    b.p.funcs[0].body = vec![
        let_(a, new),
        let_(c, a.e()),
        append(b.get(a.e(), "name"), text("!")),
        set(b.get(a.e(), "x"), int(5)),
        print(vec![b.get(a.e(), "name"), b.get(a.e(), "x"), text(" "), b.get(c.e(), "name"), b.get(c.e(), "x")]),
        let_(xs, list_of(ps, vec![a.e(), c.e()])),
        // The method moves the list that holds its receiver.
        print(vec![b.call(rename, vec![elem(&b, 0), text("#"), xs.e()])]),
        for_(i, int(0), int(9), 1, vec![run(b.call(rename, vec![elem(&b, 1), text("+"), xs.e()]))]),
        run(b.call(rename, vec![a.e(), b.get(a.e(), "name"), xs.e()])),
        print(vec![
            b.get(elem(&b, 0), "name"),
            text(" "),
            b.get(elem(&b, 1), "name"),
            text(" "),
            b.get(elem(&b, -1), "name"),
            text(" "),
            b.get(a.e(), "name"),
        ]),
        let_(t, ex(ExprKind::TupleLit(vec![elem(&b, 0), b.get(elem(&b, 1), "name")]), pair)),
        set(elem(&b, 0), elem(&b, 2)),
        print(vec![b.get(ex(ExprKind::TupleField(Box::new(t.e()), 0), p), "name"), ex(ExprKind::TupleField(Box::new(t.e()), 1), STR)]),
        let_(o, some(elem(&b, 0), opt)),
        print(vec![b.get(b.unwrap(o.e()), "name"), is_none(o.e())]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("pq!5 pq1\n6\npq!# pq+++++++++ pq! pq!pq!\npq!#pq+++++++++\npq!false\n");
}

#[test]
fn weak_references_and_destructors() {
    let mut b = B::new();
    let node = b.class("Node", None, &[("name", STR)]);
    let id = b.class_id(node);
    let weak = b.ty(Type::Weak(id));
    let opt_weak = b.opt(weak);
    let opt = b.opt(node);
    b.field(node, "parent", opt_weak);
    let children = b.list(node);
    b.field(node, "children", children);
    let del = b.declare("Node.del", &[("self", node)], UNIT, false);
    b.p.classes[id.0 as usize].del = Some(del);
    b.p.funcs[del.0 as usize].body = vec![print(vec![text("del "), b.get(V(LocalId(0), node).e(), "name")])];
    let mut f = F { locals: vec![] };
    let (root, w, kid) = (f.mutable("root", opt), f.var("w", weak), f.var("kid", node));
    let make = |b: &B, f: &mut F, name: &str, parent: Expr| {
        b.create(f, node, vec![("name", concat(vec![text("n-"), text(name)])), ("parent", parent), ("children", list_of(children, vec![]))])
    };
    let new_root = make(&b, &mut f, "root", none(opt_weak));
    let weak_of = |e: Expr| bi(Builtin::WeakNew, vec![e], weak);
    let new_kid = make(&b, &mut f, "kid", some(weak_of(b.unwrap(root.e())), opt_weak));
    let alive = |e: Expr| not(is_none(bi(Builtin::WeakGet, vec![e], opt)));
    let parent = b.unwrap(b.get(kid.e(), "parent"));
    b.p.funcs[0].body = vec![
        let_(root, some(new_root, opt)),
        let_(w, weak_of(b.unwrap(root.e()))),
        st(StmtKind::Block(vec![
            let_(kid, new_kid),
            run(bi(Builtin::ListPush, vec![b.get(b.unwrap(root.e()), "children"), kid.e()], UNIT)),
            print(vec![b.get(b.unwrap(bi(Builtin::WeakGet, vec![parent], opt)), "name"), alive(w.e())]),
        ])),
        set(root.e(), none(opt)),
        print(vec![text("end "), alive(w.e())]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("n-roottrue\ndel n-root\ndel n-kid\nend false\n");
}

#[test]
fn moved_variables_can_be_used_again() {
    let mut b = B::new();
    let strs = b.list(STR);
    // Stores its second parameter, so the caller hands over the reference.
    let keep = b.func("keep", &[("xs", strs), ("s", STR)], UNIT, false, |_, p| {
        vec![run(bi(Builtin::ListPush, vec![p[0].e(), p[1].e()], UNIT))]
    });
    let id = b.func("id", &[("s", STR)], STR, false, |_, p| vec![ret(p[0].e())]);
    let twice = b.func("twice", &[("a", STR), ("b", STR)], STR, false, |_, p| vec![ret(concat(vec![p[0].e(), p[1].e()]))]);
    let mut f = F { locals: vec![] };
    let (xs, s, i, t) = (f.var("xs", strs), f.mutable("s", STR), f.var("i", INT), f.var("t", STR));
    b.p.funcs[0].body = vec![
        let_(xs, list_of(strs, vec![])),
        let_(s, concat(vec![text("a"), text("b")])),
        for_(
            i,
            int(0),
            int(3),
            1,
            vec![
                let_(t, concat(vec![s.e(), show(i.e())])),
                run(b.call(keep, vec![xs.e(), s.e()])),
                set(s.e(), t.e()),
                if_(bin(BinOp::Eq, i.e(), int(1)), vec![run(b.call(keep, vec![xs.e(), t.e()]))], vec![]),
            ],
        ),
        run(b.call(keep, vec![xs.e(), b.call(id, vec![s.e()])])),
        print(vec![b.call(twice, vec![s.e(), b.call(id, vec![s.e()])])]),
        print(vec![bi(Builtin::StrJoin, vec![text(","), xs.e()], STR)]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("ab012ab012\nab,ab0,ab01,ab01,ab012\n");
}

#[test]
fn dict_values_and_tuple_keys() {
    let mut b = B::new();
    let key = b.ty(Type::Tuple(vec![INT, STR]));
    let part = |e: Expr, i: u32| {
        let ty = if i == 0 { INT } else { STR };
        ex(ExprKind::TupleField(Box::new(e), i), ty)
    };
    let hash = b.func("hash", &[("k", key)], INT, false, |_, p| {
        vec![ret(bi(
            Builtin::HashCombine,
            vec![bi(Builtin::HashInt, vec![part(p[0].e(), 0)], INT), bi(Builtin::HashStr, vec![part(p[0].e(), 1)], INT)],
            INT,
        ))]
    });
    let eq = b.func("eq", &[("a", key), ("b", key)], BOOL, false, |_, p| {
        vec![ret(ex(
            ExprKind::And(
                Box::new(bin(BinOp::Eq, part(p[0].e(), 0), part(p[1].e(), 0))),
                Box::new(bi(Builtin::StrEq, vec![part(p[0].e(), 1), part(p[1].e(), 1)], BOOL)),
            ),
            BOOL,
        ))]
    });
    b.p.key_ops.insert(key, KeyOps { hash, eq });
    let strs = b.list(STR);
    let d_ty = b.dict(key, strs);
    let opt = b.opt(strs);
    let mut f = F { locals: vec![] };
    let (d, i, got) = (f.var("d", d_ty), f.var("i", INT), f.var("got", opt));
    let k = |i: Expr| ex(ExprKind::TupleLit(vec![bin(BinOp::Mod, i.clone(), int(10)), show(bin(BinOp::Mod, i, int(3)))]), key);
    let get = |k: Expr| bi(Builtin::DictGet, vec![d.e(), k], opt);
    b.p.funcs[0].body = vec![
        let_(d, ex(ExprKind::DictLit(vec![]), d_ty)),
        for_(
            i,
            int(0),
            int(100),
            1,
            vec![
                let_(got, get(k(i.e()))),
                if_(
                    is_none(got.e()),
                    vec![set(b.at(d.e(), k(i.e())), list_of(strs, vec![show(i.e())]))],
                    vec![run(bi(Builtin::ListPush, vec![b.unwrap(got.e()), show(i.e())], UNIT))],
                ),
            ],
        ),
        print(vec![bi(Builtin::DictLen, vec![d.e()], INT), text(" "), bi(Builtin::StrJoin, vec![text(" "), b.at(d.e(), k(int(7)))], STR)]),
        // Replaces an entry by something computed from it.
        set(b.at(d.e(), k(int(7))), bi(Builtin::ListSlice, vec![b.at(d.e(), k(int(7))), int(0), int(1)], strs)),
        run(bi(Builtin::DictRemove, vec![d.e(), k(int(8))], BOOL)),
        print(vec![bi(Builtin::DictLen, vec![d.e()], INT), text(" "), bi(Builtin::ListLen, vec![b.at(d.e(), k(int(7)))], INT)]),
        run(bi(Builtin::DictClear, vec![d.e()], UNIT)),
        print(vec![is_none(get(k(int(1))))]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("30 7 37 67 97\n29 1\ntrue\n");
}

#[test]
fn boxed_references_and_mutated_parameters() {
    let mut b = B::new();
    let fun = b.func_ty(&[STR], UNIT);
    let set_it = b.closure("set_it", &[("s", STR)], &[("text", STR, true)], UNIT, |_, p, c| {
        vec![print(vec![text("was "), c[0].e()]), set(c[0].e(), p[0].e())]
    });
    let trim = b.func("trim", &[("s", STR), ("n", INT)], STR, false, |_, p| {
        vec![
            while_(
                bin(BinOp::Gt, bi(Builtin::StrLen, vec![p[0].e()], INT), p[1].e()),
                vec![set(p[0].e(), bi(Builtin::StrSlice, vec![p[0].e(), int(1), int(99)], STR))],
            ),
            ret(p[0].e()),
        ]
    });
    b.mutate_param(trim, 0);
    let mut f = F { locals: vec![] };
    let (s, g, i, long) = (f.boxed("s", STR), f.var("g", fun), f.var("i", INT), f.var("long", STR));
    let call = |a: Expr| run(ex(ExprKind::CallClosure(Box::new(g.e()), vec![a]), UNIT));
    b.p.funcs[0].body = vec![for_(
        i,
        int(0),
        int(2),
        1,
        vec![
            let_(s, concat(vec![text("start"), show(i.e())])),
            let_(g, ex(ExprKind::Closure { func: set_it, captures: vec![s.0] }, fun)),
            call(concat(vec![s.e(), text("x")])),
            // The argument is the box's own value.
            call(s.e()),
            append(s.e(), text("y")),
            let_(long, s.e()),
            print(vec![s.e(), text(" "), b.call(trim, vec![long.e(), int(3)]), text(" "), long.e()]),
        ],
    )];
    b.p.funcs[0].locals = f.locals;
    b.expect("was start0\nwas start0x\nstart0xy 0xy start0xy\nwas start1\nwas start1x\nstart1xy 1xy start1xy\n");
}

/// Binary search tree with a lookup that walks down and an insert that changes it on the way.
#[test]
fn walking_a_tree_does_not_count() {
    let mut b = B::new();
    let node = b.class("Node", None, &[("key", INT)]);
    let opt = b.opt(node);
    b.field(node, "left", opt);
    b.field(node, "right", opt);
    let find = b.func("find", &[("node", opt), ("key", INT)], INT, false, |_, _| vec![]);
    b.mutate_param(find, 0);
    let mut f = F { locals: b.p.funcs[find.0 as usize].locals.clone() };
    let (at, key) = (V(LocalId(0), opt), V(LocalId(1), INT));
    let (steps, here, prev) = (f.mutable("steps", INT), f.var("here", node), f.mutable("prev", opt));
    b.p.funcs[find.0 as usize].body = vec![
        let_(steps, int(0)),
        let_(prev, none(opt)),
        while_(
            not(is_none(at.e())),
            vec![
                let_(here, b.unwrap(at.e())),
                set(prev.e(), at.e()),
                if_(bin(BinOp::Eq, b.get(here.e(), "key"), key.e()), vec![ret(steps.e())], vec![]),
                if_(
                    bin(BinOp::Lt, key.e(), b.get(here.e(), "key")),
                    vec![set(at.e(), b.get(here.e(), "left"))],
                    vec![set(at.e(), b.get(here.e(), "right"))],
                ),
                op(steps.e(), BinOp::Add, int(1)),
            ],
        ),
        ret(bin(BinOp::Sub, int(0), b.get(b.unwrap(prev.e()), "key"))),
    ];
    b.p.funcs[find.0 as usize].locals = f.locals;
    // Unlinks everything below the root while a variable stands in the middle of it.
    let mut f = F { locals: vec![] };
    let (root, cur, i) = (f.mutable("root", opt), f.mutable("cur", node), f.var("i", INT));
    let keys = b.list(INT);
    let ks = f.var("ks", keys);
    let new = b.create(&mut f, node, vec![("key", b.at(ks.e(), i.e())), ("left", none(opt)), ("right", none(opt))]);
    let fresh = f.var("fresh", node);
    let descend = |b: &B, side: &str| {
        let next = b.get(cur.e(), side);
        vec![if_(
            is_none(next.clone()),
            vec![set(next.clone(), some(fresh.e(), opt)), st(StmtKind::Break)],
            vec![set(cur.e(), b.unwrap(next))],
        )]
    };
    let insert = vec![
        let_(fresh, new),
        if_(
            is_none(root.e()),
            vec![set(root.e(), some(fresh.e(), opt))],
            vec![
                let_(cur, b.unwrap(root.e())),
                while_(
                    ex(ExprKind::Bool(true), BOOL),
                    vec![if_(bin(BinOp::Lt, b.at(ks.e(), i.e()), b.get(cur.e(), "key")), descend(&b, "left"), descend(&b, "right"))],
                ),
            ],
        ),
    ];
    let look = |b: &B, k: i128| b.call(find, vec![root.e(), int(k)]);
    b.p.funcs[0].body = vec![
        let_(root, none(opt)),
        let_(ks, list_of(keys, [50, 20, 80, 10, 30, 70, 90].map(int).into())),
        for_(i, int(0), int(7), 1, insert),
        print(vec![look(&b, 50), look(&b, 30), look(&b, 90), look(&b, 31), look(&b, 5)]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("022-30-10\n");
    let source = b.emit(CTarget::Native, false, false).source;
    let body = source.split("int64_t f_find(wr_obj *node_0, int64_t key_1) {").nth(1).unwrap().split("\n}").next().unwrap();
    assert!(!body.contains("retain") && !body.contains("release"), "{body}");
}

#[test]
fn a_variable_that_outlives_its_source_counts() {
    let mut b = B::new();
    let (c, make) = thing(&mut b);
    let holder = b.class("Holder", None, &[("item", c)]);
    let opt = b.opt(c);
    let mut f = F { locals: vec![] };
    let (last, h, i) = (f.mutable("last", opt), f.var("h", holder), f.var("i", INT));
    let new = b.create(&mut f, holder, vec![("item", b.call(make, vec![show(i.e())]))]);
    b.p.funcs[0].body = vec![
        let_(last, none(opt)),
        for_(i, int(0), int(3), 1, vec![let_(h, new), set(last.e(), some(b.get(h.e(), "item"), opt))]),
        print(vec![b.get(b.unwrap(last.e()), "name")]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("<2>\n");
}

/// The first value of a cursor is the last use of its source, which still must not be moved into it.
#[test]
fn a_cursor_does_not_take_over_its_source() {
    let mut b = B::new();
    let (c, make) = thing(&mut b);
    let f = b.func("last_name", &[("a", c), ("first", BOOL)], STR, false, |_, _| vec![]);
    let (a, first) = (V(LocalId(0), c), V(LocalId(1), BOOL));
    let mut l = F { locals: b.p.funcs[f.0 as usize].locals.clone() };
    let cur = l.mutable("cur", c);
    let either = |x: Expr, y: Expr| ex(ExprKind::Cond(Box::new(first.e()), Box::new(x), Box::new(y)), c);
    b.p.funcs[f.0 as usize].body = vec![
        let_(cur, either(a.e(), a.e())),
        if_(first.e(), vec![set(cur.e(), cur.e())], vec![]),
        ret(b.get(cur.e(), "name")),
    ];
    b.p.funcs[f.0 as usize].locals = l.locals;
    let call = |b: &B, n, first| b.call(f, vec![b.call(make, vec![text(n)]), ex(ExprKind::Bool(first), BOOL)]);
    b.p.funcs[0].body = vec![print(vec![call(&b, "x", true), call(&b, "y", false)])];
    b.expect("<x><y>\n");
}

/// A value found in a dict must survive the replacement of its entry.
#[test]
fn a_looked_up_value_outlives_its_entry() {
    let mut b = B::new();
    let (c, make) = thing(&mut b);
    let (dict, opt) = (b.dict(STR, c), b.opt(c));
    let mut f = F { locals: vec![] };
    let (d, v, w) = (f.var("d", dict), f.var("v", c), f.var("w", opt));
    let new = |b: &B, n| b.call(make, vec![text(n)]);
    let find = |k| bi(Builtin::DictGet, vec![d.e(), text(k)], opt);
    b.p.funcs[0].body = vec![
        let_(d, ex(ExprKind::DictLit(vec![(text("k"), new(&b, "old")), (text("m"), new(&b, "gone"))]), dict)),
        let_(v, b.unwrap(find("k"))),
        let_(w, find("m")),
        set(b.at(d.e(), text("k")), new(&b, "new")),
        run(bi(Builtin::DictRemove, vec![d.e(), text("m")], BOOL)),
        print(vec![b.get(v.e(), "name"), b.get(b.unwrap(w.e()), "name"), b.get(b.at(d.e(), text("k")), "name")]),
    ];
    b.p.funcs[0].locals = f.locals;
    b.expect("<old><gone><new>\n");
}

/// `__del__` runs while an error passes through, and handles errors of its own.
#[test]
fn a_destructor_does_not_see_the_error_that_caused_it() {
    let mut b = B::new();
    let error = b.error;
    let risky = b.declare("risky", &[("fail", BOOL)], INT, true);
    let mut l = F { locals: b.p.funcs[risky.0 as usize].locals.clone() };
    let fail = V(LocalId(0), BOOL);
    b.p.funcs[risky.0 as usize].body = vec![if_(fail.e(), vec![b.raise(&mut l, error, text("risky"))], vec![]), ret(int(5))];
    b.p.funcs[risky.0 as usize].locals = l.locals;
    let c = b.class("Guard", None, &[("n", INT)]);
    let del = b.declare("Guard.del", &[("self", c)], UNIT, false);
    let mut l = F { locals: b.p.funcs[del.0 as usize].locals.clone() };
    let e = l.var("e", error);
    let call = |b: &B, fail| b.call(risky, vec![ex(ExprKind::Bool(fail), BOOL)]);
    let handler = |b: &B| vec![Catch { class: b.class_id(error), var: Some(e.0), body: vec![print(vec![b.get(e.e(), "message")])] }];
    b.p.funcs[del.0 as usize].body = vec![try_(vec![print(vec![call(&b, false)]), print(vec![call(&b, true)])], handler(&b), None)];
    b.p.funcs[del.0 as usize].locals = l.locals;
    let id = b.class_id(c);
    b.p.classes[id.0 as usize].del = Some(del);
    let mut f = F { locals: vec![] };
    let (g, e) = (f.var("g", c), f.var("e", error));
    let new = b.create(&mut f, c, vec![("n", int(1))]);
    let raise = b.raise(&mut f, error, text("outer"));
    b.p.funcs[0].body = vec![try_(
        vec![let_(g, new), if_(bin(BinOp::Eq, b.get(g.e(), "n"), int(1)), vec![raise], vec![]), print(vec![b.get(g.e(), "n")])],
        vec![Catch { class: b.class_id(error), var: Some(e.0), body: vec![print(vec![b.get(e.e(), "message")])] }],
        None,
    )];
    b.p.funcs[0].locals = f.locals;
    b.expect("5\nrisky\nouter\n");
}
