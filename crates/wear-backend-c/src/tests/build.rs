//! Builds typed IR by hand and runs the generated C code.

use crate::*;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use wear_ir::*;
use wear_syntax::source::Span;

pub const UNIT: TypeId = TypeTable::UNIT;
pub const BOOL: TypeId = TypeTable::BOOL;
pub const INT: TypeId = TypeTable::INT;
pub const FLOAT: TypeId = TypeTable::FLOAT;
pub const STR: TypeId = TypeTable::STR;

/// A program under construction. Class 0 is `Error(message)`.
pub struct B {
    pub p: Program,
    pub error: TypeId,
}

#[derive(Clone, Copy)]
pub struct V(pub LocalId, pub TypeId);

/// Locals of the function that is being defined.
pub struct F {
    pub locals: Vec<Local>,
}

impl F {
    fn add(&mut self, name: &str, ty: TypeId, mutated: bool, boxed: bool) -> V {
        self.locals.push(Local { name: name.into(), ty, boxed, mutated, hidden: false });
        V(LocalId(self.locals.len() as u32 - 1), ty)
    }
    pub fn var(&mut self, name: &str, ty: TypeId) -> V {
        self.add(name, ty, false, false)
    }
    pub fn mutable(&mut self, name: &str, ty: TypeId) -> V {
        self.add(name, ty, true, false)
    }
    pub fn boxed(&mut self, name: &str, ty: TypeId) -> V {
        self.add(name, ty, true, true)
    }
}

impl B {
    pub fn new() -> B {
        let p = Program {
            types: TypeTable::new(),
            classes: vec![],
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
        let mut b = B { p, error: UNIT };
        b.declare("main", &[], UNIT, false);
        b.error = b.class("Error", None, &[("message", STR)]);
        b
    }

    pub fn ty(&mut self, t: Type) -> TypeId {
        self.p.types.intern(t)
    }
    pub fn list(&mut self, t: TypeId) -> TypeId {
        self.ty(Type::List(t))
    }
    pub fn dict(&mut self, k: TypeId, v: TypeId) -> TypeId {
        self.ty(Type::Dict(k, v))
    }
    pub fn opt(&mut self, t: TypeId) -> TypeId {
        self.ty(Type::Optional(t))
    }
    pub fn func_ty(&mut self, params: &[TypeId], ret: TypeId) -> TypeId {
        self.ty(Type::Func { params: params.to_vec(), ret })
    }

    pub fn class(&mut self, name: &str, base: Option<TypeId>, fields: &[(&str, TypeId)]) -> TypeId {
        let base = base.map(|b| self.class_id(b));
        let mut all = base.map_or(vec![], |b| self.p.classes[b.0 as usize].fields.clone());
        all.extend(fields.iter().map(|(n, t)| Field { name: n.to_string(), ty: *t }));
        let id = ClassId(self.p.classes.len() as u32);
        let vtable = base.map_or(vec![None; self.p.slots.len()], |b| self.p.classes[b.0 as usize].vtable.clone());
        let del = base.and_then(|b| self.p.classes[b.0 as usize].del);
        self.p.classes.push(Class { name: name.into(), symbol: name.into(), base, fields: all, vtable, del });
        self.ty(Type::Class(id))
    }
    pub fn class_id(&self, t: TypeId) -> ClassId {
        match self.p.types.get(t) {
            Type::Class(c) => *c,
            other => panic!("{other:?}"),
        }
    }
    /// Adds fields later, for recursive types.
    pub fn field(&mut self, class: TypeId, name: &str, ty: TypeId) {
        let c = self.class_id(class);
        self.p.classes[c.0 as usize].fields.push(Field { name: name.into(), ty });
    }
    pub fn structure(&mut self, name: &str, fields: &[(&str, TypeId)]) -> TypeId {
        let id = StructId(self.p.structs.len() as u32);
        let fields = fields.iter().map(|(n, t)| Field { name: n.to_string(), ty: *t }).collect();
        self.p.structs.push(Struct { name: name.into(), symbol: name.into(), fields });
        self.ty(Type::Struct(id))
    }
    pub fn global(&mut self, name: &str, ty: TypeId, needs_check: bool) -> Expr {
        self.p.globals.push(Global { name: name.into(), symbol: name.into(), ty, needs_check, varies: true });
        ex(ExprKind::Global(GlobalId(self.p.globals.len() as u32 - 1)), ty)
    }
    /// New method slot; `impls` are pairs of class and function.
    pub fn slot(&mut self, class: TypeId, params: &[TypeId], ret: TypeId, raises: bool, impls: &[(TypeId, FuncId)]) -> SlotId {
        let id = SlotId(self.p.slots.len() as u32);
        let class = self.class_id(class);
        self.p.slots.push(Slot { name: "m".into(), class, params: params.to_vec(), ret, raises });
        for i in 0..self.p.classes.len() {
            // The nearest class that implements the method.
            let mut at = Some(ClassId(i as u32));
            let mut found = None;
            while let (Some(c), None) = (at, found) {
                found = impls.iter().find(|(t, _)| self.class_id(*t) == c).map(|(_, f)| *f);
                at = self.p.classes[c.0 as usize].base;
            }
            self.p.classes[i].vtable.push(found);
        }
        id
    }

    pub fn declare(&mut self, name: &str, params: &[(&str, TypeId)], ret: TypeId, raises: bool) -> FuncId {
        let locals: Vec<Local> =
            params.iter().map(|(n, t)| Local { name: n.to_string(), ty: *t, boxed: false, mutated: false, hidden: false }).collect();
        self.p.funcs.push(Func {
            name: name.into(),
            symbol: name.replace('.', "_"),
            params: (0..locals.len() as u32).map(LocalId).collect(),
            captures: vec![],
            ret,
            locals,
            body: vec![],
            raises,
            self_inout: false,
            is_closure: false,
            origin: None,
            called: None,
            called_as: None,
            export: None,
            defaults: vec![],
            span: Span::default(),
        });
        FuncId(self.p.funcs.len() as u32 - 1)
    }
    pub fn define(&mut self, id: FuncId, body: impl FnOnce(&mut F, &[V]) -> Block) {
        let f = &mut self.p.funcs[id.0 as usize];
        let mut ctx = F { locals: std::mem::take(&mut f.locals) };
        let params: Vec<V> = f.params.iter().map(|l| V(*l, ctx.locals[l.0 as usize].ty)).collect();
        f.body = body(&mut ctx, &params);
        f.locals = ctx.locals;
    }
    pub fn func(
        &mut self,
        name: &str,
        params: &[(&str, TypeId)],
        ret: TypeId,
        raises: bool,
        body: impl FnOnce(&mut F, &[V]) -> Block,
    ) -> FuncId {
        let id = self.declare(name, params, ret, raises);
        self.define(id, body);
        id
    }
    pub fn main(&mut self, body: impl FnOnce(&mut F) -> Block) {
        self.define(FuncId(0), |f, _| body(f));
    }
    pub fn mutate_param(&mut self, f: FuncId, i: usize) {
        self.p.funcs[f.0 as usize].locals[i].mutated = true;
    }
    /// Closure function with captured locals `(name, type, boxed)`.
    pub fn closure(
        &mut self,
        name: &str,
        params: &[(&str, TypeId)],
        captures: &[(&str, TypeId, bool)],
        ret: TypeId,
        body: impl FnOnce(&mut F, &[V], &[V]) -> Block,
    ) -> FuncId {
        let id = self.declare(name, params, ret, false);
        let f = &mut self.p.funcs[id.0 as usize];
        f.is_closure = true;
        for (n, t, boxed) in captures {
            f.captures.push(LocalId(f.locals.len() as u32));
            f.locals.push(Local { name: n.to_string(), ty: *t, boxed: *boxed, mutated: *boxed, hidden: false });
        }
        let caps: Vec<V> = f.captures.iter().map(|l| V(*l, f.locals[l.0 as usize].ty)).collect();
        self.define(id, |f, p| body(f, p, &caps));
        id
    }

    pub fn call(&self, f: FuncId, args: Vec<Expr>) -> Expr {
        ex(ExprKind::Call(f, args), self.p.funcs[f.0 as usize].ret)
    }
    pub fn get(&self, base: Expr, name: &str) -> Expr {
        let fields = match self.p.types.get(base.ty) {
            Type::Class(c) => &self.p.classes[c.0 as usize].fields,
            Type::Struct(s) => &self.p.structs[s.0 as usize].fields,
            other => panic!("{other:?}"),
        };
        let i = fields.iter().position(|f| f.name == name).unwrap();
        let ty = fields[i].ty;
        ex(ExprKind::Field(Box::new(base), i as u32), ty)
    }
    pub fn at(&self, list: Expr, i: Expr) -> Expr {
        match self.p.types.get(list.ty) {
            Type::List(e) => {
                let e = *e;
                ex(ExprKind::Index { list: Box::new(list), index: Box::new(i), unchecked: false }, e)
            }
            Type::Dict(_, v) => {
                let v = *v;
                ex(ExprKind::DictIndex(Box::new(list), Box::new(i)), v)
            }
            other => panic!("{other:?}"),
        }
    }
    pub fn unwrap(&self, e: Expr) -> Expr {
        let Type::Optional(t) = self.p.types.get(e.ty) else { panic!() };
        ex(ExprKind::Unwrap { expr: Box::new(e), checked: false }, *t)
    }
    /// `x = New(class); x.f = v; ...; x` as constructors are inlined by the front end.
    pub fn create(&self, f: &mut F, class: TypeId, fields: Vec<(&str, Expr)>) -> Expr {
        let me = f.var("me", class);
        let mut body = vec![let_(me, ex(ExprKind::New(self.class_id(class)), class))];
        for (name, v) in fields {
            body.push(set(self.get(me.e(), name), v));
        }
        ex(ExprKind::Block(body, Box::new(me.e())), class)
    }
    pub fn raise(&self, f: &mut F, class: TypeId, message: Expr) -> Stmt {
        let e = self.create(f, class, vec![("message", message)]);
        st(StmtKind::Raise(e))
    }

    // --------------------------------------------------------------- running

    pub fn emit(&self, target: CTarget, debug: bool, lib: bool) -> COutput {
        let mut map = SourceMap::new();
        map.add("test.wr", "line one\nline two\n");
        let options = COptions { target, debug, lib, portable: false };
        let diags = check(&self.p, &map, &options);
        assert!(diags.is_empty(), "{diags:?}");
        emit(&self.p, &map, &options)
    }

    /// Runs the program in all relevant ways and compares the output and exit code.
    pub fn expect(&self, stdout: &str) {
        self.expect_exit(stdout, "", 0);
    }

    pub fn expect_exit(&self, stdout: &str, stderr: &str, code: i32) {
        for debug in [false, true] {
            let out = self.emit(CTarget::Native, debug, false);
            for (cc, flags) in COMPILERS {
                let got = compile_and_run(&out.source, cc, flags);
                assert_eq!((got.0.as_str(), got.2), (stdout, code), "{cc} {flags:?} debug={debug}\nstderr: {}", got.1);
                assert!(got.1.contains(stderr), "{cc} debug={debug}: {:?} not in {:?}", stderr, got.1);
                if stderr.is_empty() {
                    assert_eq!(got.1, "", "{cc} debug={debug}");
                }
            }
        }
    }
}

/// On Windows gcc is MinGW; the sanitizers need more than is there.
#[cfg(windows)]
const COMPILERS: &[(&str, &[&str])] = &[("gcc", &["-O1"]), ("gcc", &["-O2"])];
#[cfg(not(windows))]
const COMPILERS: &[(&str, &[&str])] = &[
    ("clang", &["-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=all", "-DWR_LIBC_MALLOC"]),
    ("clang", &["-O2"]),
    ("gcc", &["-O2"]),
];

pub fn compile(source: &str, cc: &str, flags: &[&str]) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("wear-c-tests-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (c, exe) = (dir.join(format!("t{id}.c")), dir.join(format!("t{id}{}", std::env::consts::EXE_SUFFIX)));
    std::fs::write(&c, source).unwrap();
    // For looking at the generated code: the file named after the test.
    if let (Ok(keep), Some(test)) = (std::env::var("WEAR_KEEP_C"), std::thread::current().name()) {
        std::fs::write(PathBuf::from(keep).join(format!("{}.c", test.rsplit("::").next().unwrap())), source).unwrap();
    }
    let out = Command::new(cc)
        .args(["-std=gnu11", "-Wall", "-Wextra", "-fwrapv", "-ffp-contract=off", "-fno-math-errno"])
        .args(flags)
        .arg("-o")
        .arg(&exe)
        .arg(&c)
        .arg("-lm")
        .output()
        .expect("the tests need clang and gcc");
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && text.is_empty(), "{cc} {flags:?} {}:\n{text}", c.display());
    let _ = std::fs::remove_file(&c);
    exe
}

pub fn compile_and_run(source: &str, cc: &str, flags: &[&str]) -> (String, String, i32) {
    let exe = compile(source, cc, flags);
    let out = Command::new(&exe).env("ASAN_OPTIONS", if cfg!(target_os = "linux") { "detect_leaks=1" } else { "" }).output().unwrap();
    let _ = std::fs::remove_file(&exe);
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (text(&out.stdout), text(&out.stderr), out.status.code().unwrap_or(-1))
}

// ------------------------------------------------------------- expressions

pub fn ex(kind: ExprKind, ty: TypeId) -> Expr {
    Expr { kind, ty, span: Span::default() }
}
pub fn st(kind: StmtKind) -> Stmt {
    Stmt { kind, span: Span::default() }
}

impl V {
    pub fn e(self) -> Expr {
        ex(ExprKind::Local(self.0), self.1)
    }
}

pub fn int(n: i128) -> Expr {
    ex(ExprKind::Int(n), INT)
}
pub fn text(s: &str) -> Expr {
    ex(ExprKind::Str(s.into()), STR)
}
pub fn none(ty: TypeId) -> Expr {
    ex(ExprKind::None, ty)
}
pub fn some(e: Expr, ty: TypeId) -> Expr {
    ex(ExprKind::Some(Box::new(e)), ty)
}
pub fn bin(op: BinOp, a: Expr, b: Expr) -> Expr {
    let ty = if op.is_comparison() { BOOL } else { a.ty };
    ex(ExprKind::Binary(op, Box::new(a), Box::new(b)), ty)
}
pub fn add(a: Expr, b: Expr) -> Expr {
    bin(BinOp::Add, a, b)
}
pub fn is_none(e: Expr) -> Expr {
    ex(ExprKind::IsNone(Box::new(e)), BOOL)
}
pub fn not(e: Expr) -> Expr {
    ex(ExprKind::Unary(UnOp::Not, Box::new(e)), BOOL)
}
pub fn up(e: Expr, ty: TypeId) -> Expr {
    ex(ExprKind::Upcast(Box::new(e)), ty)
}
pub fn bi(b: Builtin, args: Vec<Expr>, ty: TypeId) -> Expr {
    ex(ExprKind::Builtin(b, args), ty)
}
pub fn concat(args: Vec<Expr>) -> Expr {
    bi(Builtin::StrConcat, args, STR)
}
pub fn show(e: Expr) -> Expr {
    let b = match e.ty {
        INT => Builtin::IntToStr,
        FLOAT => Builtin::FloatToStr,
        _ => Builtin::BoolToStr,
    };
    bi(b, vec![e], STR)
}
pub fn list_of(ty: TypeId, items: Vec<Expr>) -> Expr {
    ex(ExprKind::ListLit(items), ty)
}

// -------------------------------------------------------------- statements

pub fn let_(v: V, e: Expr) -> Stmt {
    st(StmtKind::Let(v.0, Some(e)))
}
pub fn set(place: Expr, e: Expr) -> Stmt {
    st(StmtKind::Assign(place, e))
}
pub fn op(place: Expr, op: BinOp, e: Expr) -> Stmt {
    st(StmtKind::OpAssign(place, op, e))
}
pub fn append(place: Expr, e: Expr) -> Stmt {
    st(StmtKind::StrAppend(place, e))
}
pub fn run(e: Expr) -> Stmt {
    st(StmtKind::Expr(e))
}
pub fn ret(e: Expr) -> Stmt {
    st(StmtKind::Return(Some(e)))
}
pub fn if_(c: Expr, a: Block, b: Block) -> Stmt {
    st(StmtKind::If(c, a, b))
}
pub fn while_(cond: Expr, body: Block) -> Stmt {
    st(StmtKind::Loop { cond, body, step: vec![] })
}
pub fn for_(v: V, start: Expr, end: Expr, step: i64, body: Block) -> Stmt {
    st(StmtKind::ForRange { var: v.0, start, end, step, body })
}
pub fn try_(body: Block, catches: Vec<Catch>, finally: Option<Block>) -> Stmt {
    st(StmtKind::Try { body, catches, finally })
}
/// Prints the values with a line end.
pub fn print(mut parts: Vec<Expr>) -> Stmt {
    parts.push(text("\n"));
    st(StmtKind::Print { parts, stderr: false })
}
