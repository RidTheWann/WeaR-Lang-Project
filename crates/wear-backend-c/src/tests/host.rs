//! Libraries, foreign functions and the wasm interface.

use super::build::*;
use crate::CTarget;
use std::process::Command;
use wear_ir::*;

fn greeter() -> B {
    let mut b = B::new();
    let ints = b.global("calls", INT, false);
    let greet = b.func("greet", &[("name", STR), ("times", INT)], STR, false, |f, p| {
        let (s, i) = (f.mutable("s", STR), f.var("i", INT));
        vec![
            op(ints.clone(), BinOp::Add, int(1)),
            let_(s, text("")),
            for_(i, int(0), p[1].e(), 1, vec![append(s.e(), concat(vec![text("hi "), p[0].e(), text(" ")]))]),
            append(s.e(), show(ints)),
            ret(s.e()),
        ]
    });
    b.p.funcs[greet.0 as usize].export = Some("greet".into());
    let half = b.func("half", &[("x", FLOAT), ("up", BOOL)], FLOAT, false, |_, p| {
        let half = bin(BinOp::Div, p[0].e(), ex(ExprKind::Float(2.0), FLOAT));
        vec![ret(ex(ExprKind::Cond(Box::new(p[1].e()), Box::new(add(half.clone(), half.clone())), Box::new(half)), FLOAT))]
    });
    b.p.funcs[half.0 as usize].export = Some("half".into());
    b.main(|_| vec![print(vec![text("loaded")])]);
    b
}

#[test]
fn native_library() {
    let out = greeter().emit(CTarget::Native, true, true);
    let header = out.header.unwrap();
    assert!(header.contains("const char *greet(const char *name, int64_t times);"), "{header}");
    let dir = std::env::temp_dir().join(format!("wear-lib-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lib.c"), out.source).unwrap();
    std::fs::write(dir.join("lib.h"), header).unwrap();
    let user = r#"
        #include <stdio.h>
        #include <string>
        #include "lib.h"
        int main() {
            for (int i = 1; i < 3; i++) {
                const char *s = greet("w\xc3\xb6", i);
                printf("%s|\n", s);
                wr_free(s);
            }
            printf("%g %g\n", half(5, false), half(5, true));
        }"#;
    std::fs::write(dir.join("main.cpp"), user).unwrap();
    let run = |program: &str, args: &[&str]| {
        let out = Command::new(program).args(args).current_dir(&dir).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        // The C library of Windows writes `\r\n`.
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
    };
    let (cc, cpp, lib) = if cfg!(windows) { ("gcc", "g++", "x.dll") } else { ("clang", "clang++", "./libx.so") };
    let flags = ["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O2", "-fwrapv", "-shared"];
    let position = if cfg!(windows) { &[][..] } else { &["-fPIC"] };
    run(cc, &[&flags[..], position, &["-o", lib, "lib.c", "-lm"]].concat());
    run(cpp, &["-o", "main", "main.cpp", lib]);
    assert_eq!(run(&dir.join("main").display().to_string(), &[]), "loaded\nhi wö 1|\nhi wö hi wö 2|\n2.5 5\n");
    std::fs::remove_dir_all(dir).unwrap();
}

fn extern_(b: &mut B, name: &str, params: &[TypeId], ret: TypeId, c: Option<&str>, js: Option<&str>) -> ExternId {
    b.p.externs.push(Extern { name: name.into(), params: params.to_vec(), ret, c: c.map(Into::into), js: js.map(Into::into) });
    ExternId(b.p.externs.len() as u32 - 1)
}

#[test]
fn c_functions() {
    let mut b = B::new();
    let i32t = b.ty(Type::Int(IntKind::I32));
    let puts = extern_(&mut b, "puts", &[STR], i32t, Some("puts"), None);
    let cbrt = extern_(&mut b, "cube_root", &[FLOAT], FLOAT, Some("cbrt"), None);
    let getenv = extern_(&mut b, "env", &[STR], STR, Some("getenv"), None);
    let chr = extern_(&mut b, "chr", &[INT], STR, Some("wr_str_chr_test"), None);
    b.main(|_| {
        vec![
            print(vec![text("one")]),
            run(ex(ExprKind::CallExtern(puts, vec![concat(vec![text("t"), text("wo")])]), i32t)),
            print(vec![ex(ExprKind::CallExtern(cbrt, vec![ex(ExprKind::Float(8.0), FLOAT)]), FLOAT)]),
            print(vec![text("["), ex(ExprKind::CallExtern(getenv, vec![text("WEAR_NOT_SET")]), STR), text("]")]),
            print(vec![ex(ExprKind::CallExtern(chr, vec![int(65)]), STR)]),
        ]
    });
    let mut out = b.emit(CTarget::Native, false, false).source;
    out.push_str("wr_str *wr_str_chr_test(int64_t c) { return wr_str_chr(c, 0); }\n");
    let sanitized = ["-O1", "-fsanitize=address,undefined", "-DWR_LIBC_MALLOC"];
    let (cc, flags) = if cfg!(windows) { ("gcc", &["-O1"][..]) } else { ("clang", &sanitized[..]) };
    let (text, errors, status) = compile_and_run(&out, cc, flags);
    assert_eq!((text.replace("\r\n", "\n"), errors, status), ("one\ntwo\n2.0\n[]\nA\n".into(), String::new(), 0));
}

#[test]
fn unsupported_signatures_are_reported() {
    let mut b = B::new();
    let ints = b.list(INT);
    let bad = b.func("bad", &[("xs", ints)], INT, false, |_, _| vec![ret(int(1))]);
    b.p.funcs[bad.0 as usize].export = Some("bad".into());
    let js = extern_(&mut b, "alert", &[STR], UNIT, None, Some("alert"));
    b.main(|_| vec![run(ex(ExprKind::CallExtern(js, vec![text("x")]), UNIT))]);
    let map = wear_syntax::source::SourceMap::new();
    let options = |target, lib| crate::COptions { target, debug: false, lib, portable: false };
    assert_eq!(crate::check(&b.p, &map, &options(CTarget::Native, false)).len(), 1);
    assert_eq!(crate::check(&b.p, &map, &options(CTarget::Native, true)).len(), 2);
    assert_eq!(crate::check(&b.p, &map, &options(CTarget::Wasm, false)).len(), 1);
}

#[test]
fn wasm_module_with_glue() {
    // Apple's clang has no wasm.
    let targets = Command::new("clang").arg("--print-targets").output().unwrap();
    if cfg!(target_os = "macos") && !String::from_utf8_lossy(&targets.stdout).contains("wasm32") {
        return;
    }
    let mut b = greeter();
    let js = b.ty(Type::JsVal);
    let callback = b.func_ty(&[STR, INT], BOOL);
    let make = extern_(&mut b, "make", &[INT], js, None, Some("(n) => ({ n, text: 'é' + n })"));
    let text_of = extern_(&mut b, "text_of", &[js], STR, None, Some("(o) => o.text"));
    let each = extern_(&mut b, "each", &[callback, FLOAT], INT, None, Some("(f, x) => f('cb', 3) ? x * 2 : -1"));
    let lambda = b.closure("lambda", &[("s", STR), ("n", INT)], &[("prefix", STR, false)], BOOL, |_, p, c| {
        vec![print(vec![c[0].e(), p[0].e(), p[1].e()]), ret(bin(BinOp::Eq, p[1].e(), int(3)))]
    });
    b.main(|f| {
        let (o, s) = (f.var("o", js), f.var("s", STR));
        vec![
            let_(o, ex(ExprKind::CallExtern(make, vec![int(-7)]), js)),
            print(vec![ex(ExprKind::CallExtern(text_of, vec![o.e()]), STR)]),
            let_(s, concat(vec![text("pre"), text("fix ")])),
            print(vec![ex(
                ExprKind::CallExtern(
                    each,
                    vec![ex(ExprKind::Closure { func: lambda, captures: vec![s.0] }, callback), ex(ExprKind::Float(21.0), FLOAT)],
                ),
                INT,
            )]),
        ]
    });
    let out = b.emit(CTarget::Wasm, true, false);
    let dir = std::env::temp_dir().join(format!("wear-wasm-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.c"), out.source).unwrap();
    let cc = Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", "-std=gnu11", "-Wall", "-Wextra", "-fwrapv", "-O2", "-nostdlib", "-ffreestanding"])
        .args(["-mbulk-memory", "-Wl,--no-entry", "-o", "a.wasm", "a.c"])
        .current_dir(&dir)
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&cc.stderr);
    assert!(cc.status.success() && errors.is_empty(), "{errors}");
    let loader = concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime/js/wasm_loader.js").replace('\\', "/");
    let loader = if cfg!(windows) { format!("file:///{loader}") } else { loader };
    let main = format!(
        "import * as loader from {loader:?};\nimport fs from 'node:fs';\n\
         const app = await loader.instantiate(fs.readFileSync('a.wasm'), {{ glue: {} }});\napp.run();\n\
         console.log(app.exports.greet('wö', 2), app.exports.half(3, true));\n",
        out.js_glue.unwrap()
    );
    std::fs::write(dir.join("a.mjs"), main).unwrap();
    let node = Command::new("node").arg("a.mjs").current_dir(&dir).output().unwrap();
    let text = String::from_utf8_lossy(&node.stdout);
    assert_eq!(text, "é-7\nprefix cb3\n42\nhi wö hi wö 1 3\n", "{}", String::from_utf8_lossy(&node.stderr));
    std::fs::remove_dir_all(dir).unwrap();
}
