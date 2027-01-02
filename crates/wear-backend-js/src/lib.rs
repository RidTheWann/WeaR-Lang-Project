//! JavaScript backend: typed IR to one self-contained ES module.
//!
//! # Representation
//!
//! | WeaR | JavaScript |
//! |---|---|
//! | `int`, sized ints, `float`, `f32`, `bool` | Number, Boolean |
//! | `str` | string (positions are code points, see `$astral` in the runtime) |
//! | `list[T]` | Array (a list of bools that stays within one function and keeps its length: Uint8Array) |
//! | tuple | Array that is never modified |
//! | `dict`, `set` | `$Dict`, `$Set` of the runtime |
//! | `T?` | `null` or the value itself |
//! | `fn(...)` | function |
//! | class | class; `Error` extends the `Error` of JavaScript |
//! | struct | class whose instances are copied when sharing could be noticed (`analysis.rs`) |
//! | enum | the tag, or an instance `{ tag, _0, _1, ... }` if any variant has a payload |
//! | `weak C` | the instance (JavaScript's collector decides when it goes) |
//!
//! # Integers
//!
//! Every `int` operation whose result could leave the exact range of a Number is checked and panics,
//! unless `ranges.rs` proves that it cannot happen. The exception is what random number generators and
//! hash functions do: `(a * b + c) % m`, `a * b & mask` and `u32(a * b)` are computed exactly even if the
//! product needs up to 64 bits.
//!
//! # Exported functions
//!
//! `export def f(...)` becomes an ES export that converts between WeaR and plain JavaScript values.
//! Numbers, booleans and strings are passed as such; numbers for `int` are truncated, and
//! wrapped for the small int types. `list[T]` is an Array, `dict` a Map (plain objects are accepted
//! as arguments), `set` a Set, a tuple an Array, `bytes` a Uint8Array, a struct a plain object with its fields: all of them
//! are **copied** in both directions, so neither side sees later changes of the other. Optionals use `null`
//! (`undefined` is accepted). Functions are wrapped. Class instances and enums with payload
//! are passed as opaque references. Errors are thrown as instances of `Error`; panics as `WearPanic`.
//!
//! # Hosts
//!
//! The module looks for these optional functions on `globalThis`: `__wear_write(fd, text)` receives all
//! output, `__wear_read()` supplies input lines (`null` at the end), and `__wear_exit(code)` is told about
//! `exit()`, uncaught errors and panics where there is no process to end.

mod analysis;
mod expr;
mod func;
pub mod gpu;
mod host;
mod js;
mod names;
mod ranges;
mod runtime;
#[cfg(test)]
mod struct_tests;
#[cfg(test)]
mod tests;

pub use host::default_values;

use analysis::{Facts, FuncFacts};
use func::Fx;
use js::{Js, Kind, Range, ANY_INT};
use names::Names;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::rc::Rc;
use wear_ir::*;
use wear_syntax::source::{FileId, SourceMap, Span};

#[derive(Clone, Debug)]
pub struct JsOptions {
    /// Library: export functions, still run top-level code on import.
    pub lib: bool,
}

#[derive(Clone, Debug)]
pub struct JsOutput {
    /// Complete ES module source, runtime included. Works in browsers, Node, Deno and Bun.
    pub code: String,
    /// TypeScript declarations of the exported functions (when there are any).
    pub dts: Option<String>,
}

pub fn emit(program: &Program, map: &SourceMap, options: &JsOptions) -> JsOutput {
    Cx::new(program, map).module(options)
}

fn prints(p: &Program) -> bool {
    let mut found = false;
    for f in &p.funcs {
        analysis::walk_block(&f.body, &mut |s| found |= matches!(s.kind, StmtKind::Print { stderr: false, .. }), &mut |_| {});
    }
    found
}

/// State shared by the whole module.
struct Cx<'a> {
    p: &'a Program,
    map: &'a SourceMap,
    facts: Facts,
    func_facts: Vec<Rc<FuncFacts>>,
    ranges: ranges::Ranges,
    names: Names,
    funcs: Vec<String>,
    classes: Vec<String>,
    /// Classes the code mentions; the others are not written.
    mentioned: Vec<bool>,
    structs: Vec<String>,
    enums: Vec<String>,
    globals: Vec<String>,
    slots: Vec<String>,
    externs: Vec<host::Callee>,
    /// Runtime functions that generated code uses.
    used: BTreeSet<&'static str>,
    /// Files that panics can come from; the first one gives plain line numbers.
    files: Vec<FileId>,
    /// An overflow in a loop may throw the bare position. Not when JavaScript calls in from outside.
    bare_throws: bool,
    /// Function values are compared somewhere, so they have to say what they are.
    compares_functions: bool,
    names_functions: bool,
    /// The program prints, so foreign functions may have to flush first.
    prints: bool,
    class_names: bool,
    /// Some literal contains a character outside the basic multilingual plane.
    astral: bool,
    /// Structs that need `$copy` and `$set`.
    copied: BTreeSet<StructId>,
    replaced: BTreeSet<StructId>,
    /// Shared instances of variants without payload.
    singletons: BTreeMap<(EnumId, u32), String>,
    key_ops: BTreeMap<TypeId, Option<String>>,
    /// Module level constants that generated code asked for.
    constants: Vec<String>,
    adapters: BTreeMap<TypeId, String>,
}

fn uses(p: &Program, b: Builtin) -> bool {
    let mut found = false;
    for f in &p.funcs {
        analysis::walk_block(&f.body, &mut |_| {}, &mut |e| found |= matches!(e.kind, ExprKind::Builtin(x, _) if x == b));
    }
    found
}

impl<'a> Cx<'a> {
    fn new(p: &'a Program, map: &'a SourceMap) -> Self {
        let facts = Facts::new(p);
        let func_facts = facts.funcs.iter().cloned().map(Rc::new).collect();
        let ranges = ranges::Ranges::new(p, &facts);
        let mut names = Names::new();
        let externs = host::callees(p, &mut names);
        let mut cx = Cx {
            p,
            map,
            facts,
            func_facts,
            ranges,
            externs,
            funcs: vec![],
            classes: vec![],
            mentioned: vec![false; p.classes.len()],
            structs: vec![],
            enums: vec![],
            globals: vec![],
            slots: vec![],
            names,
            used: BTreeSet::new(),
            files: vec![p.funcs[p.main.0 as usize].span.file],
            bare_throws: p.funcs.iter().all(|f| f.export.is_none()),
            compares_functions: uses(p, Builtin::SameFn) || uses(p, Builtin::HashFn) || uses(p, Builtin::FnIsClass),
            names_functions: uses(p, Builtin::FnName),
            prints: prints(p),
            class_names: false,
            astral: false,
            copied: BTreeSet::new(),
            replaced: BTreeSet::new(),
            singletons: BTreeMap::new(),
            key_ops: BTreeMap::new(),
            constants: vec![],
            adapters: BTreeMap::new(),
        };
        let names = &mut cx.names;
        cx.classes = p.classes.iter().map(|c| names.module(&c.symbol)).collect();
        cx.structs = p.structs.iter().map(|c| names.module(&c.symbol)).collect();
        cx.enums = p.enums.iter().map(|c| names.module(&c.symbol)).collect();
        cx.funcs = p.funcs.iter().map(|f| if f.is_closure { String::new() } else { names.module(&f.symbol) }).collect();
        cx.globals = p.globals.iter().map(|g| names.module(&g.symbol)).collect();
        cx.slots = method_names(p);
        cx
    }

    /// Marks a runtime function as used and gives its name.
    fn rt(&mut self, name: &'static str) -> &'static str {
        self.used.insert(name);
        name
    }

    /// Source position for panics, see the runtime.
    fn at(&mut self, span: Span) -> String {
        if span.file.0 as usize >= self.map.files.len() {
            return "0".into();
        }
        let file = match self.files.iter().position(|f| *f == span.file) {
            Some(i) => i,
            None => {
                self.files.push(span.file);
                self.files.len() - 1
            }
        };
        let (line, _) = self.map.line_col(span.file, span.lo);
        (file * (1 << 20) + line).to_string()
    }

    fn literal(&mut self, s: &str) {
        self.astral |= s.chars().any(|c| c as u32 > 0xffff);
    }

    fn type_range(&self, ty: TypeId) -> Range {
        match self.p.types.get(ty) {
            Type::Int(kind) => expr::int_limits(*kind),
            _ => ANY_INT,
        }
    }

    fn element(&self, ty: TypeId) -> TypeId {
        match self.p.types.get(ty) {
            Type::List(t) | Type::Set(t) => *t,
            _ => TypeTable::UNIT,
        }
    }

    fn fields_of(&self, ty: TypeId) -> &'a [Field] {
        match self.p.types.get(ty) {
            Type::Class(c) => &self.p.classes[c.0 as usize].fields,
            Type::Struct(s) => &self.p.structs[s.0 as usize].fields,
            _ => &[],
        }
    }

    fn field(&self, ty: TypeId, i: u32) -> String {
        property_names(self.fields_of(ty)).swap_remove(i as usize)
    }

    fn class(&mut self, c: ClassId) -> String {
        self.mentioned[c.0 as usize] = true;
        self.classes[c.0 as usize].clone()
    }

    fn error_root(&mut self) -> String {
        self.class(self.p.error_class)
    }

    fn singleton(&mut self, id: EnumId, variant: u32) -> String {
        if let Some(name) = self.singletons.get(&(id, variant)) {
            return name.clone();
        }
        let en = &self.p.enums[id.0 as usize];
        let name = self.names.module(&format!("{}_{}", en.symbol, en.variants[variant as usize].name));
        self.singletons.insert((id, variant), name.clone());
        name
    }

    /// Name of the `{ hash, eq }` object for keys that are compared by value.
    fn key_ops(&mut self, key: TypeId) -> Option<String> {
        if let Some(ops) = self.key_ops.get(&key) {
            return ops.clone();
        }
        let ops = match self.p.key_ops.get(&key) {
            Some(ops) if !self.compares_tags(key, ops) => {
                let name = self.names.module("$keys");
                let (hash, eq) = (&self.funcs[ops.hash.0 as usize], &self.funcs[ops.eq.0 as usize]);
                self.constants.push(format!("const {name} = {{ hash: {hash}, eq: {eq} }};"));
                Some(name)
            }
            _ => None,
        };
        self.key_ops.insert(key, ops.clone());
        ops
    }

    /// Plain enums are numbers. Unless the program has its own `__eq__`, a Map can take them as keys.
    fn compares_tags(&self, key: TypeId, ops: &KeyOps) -> bool {
        let Type::Enum(id) = self.p.types.get(key) else { return false };
        if !self.p.enums[id.0 as usize].is_plain() {
            return false;
        }
        let f = &self.p.funcs[ops.eq.0 as usize];
        let [Stmt { kind: StmtKind::Return(Some(e)), .. }] = f.body.as_slice() else { return false };
        let is_param = |e: &Expr, i: usize| match &e.kind {
            ExprKind::EnumTag(a) => matches!(a.kind, ExprKind::Local(l) if l.0 as usize == i),
            _ => false,
        };
        matches!(&e.kind, ExprKind::Binary(BinOp::Eq, a, b) if is_param(a, 0) && is_param(b, 1))
    }

    // ------------------------------------------------------- copying structs

    /// A copy of a value whose type `Facts::is_mutable`.
    fn copy(&mut self, js: Js, ty: TypeId) -> Js {
        let kind = js.kind.max(Kind::Pure);
        match self.p.types.get(ty) {
            Type::Struct(id) => {
                self.need_copy(*id);
                Js::call(format!("{}.$copy()", js.object()), kind)
            }
            _ => Js::call(format!("({})({})", self.copier(ty), js.arg()), kind),
        }
    }

    fn need_copy(&mut self, id: StructId) {
        if self.copied.insert(id) {
            let p = self.p;
            for f in &p.structs[id.0 as usize].fields {
                self.need_copy_in(f.ty);
            }
        }
    }

    fn need_copy_in(&mut self, ty: TypeId) {
        if !self.facts.is_mutable(ty) {
            return;
        }
        match self.p.types.get(ty) {
            Type::Struct(id) => self.need_copy(*id),
            Type::Optional(t) => self.need_copy_in(*t),
            Type::Tuple(ts) => ts.iter().for_each(|t| self.need_copy_in(*t)),
            _ => {}
        }
    }

    /// Source of a function that copies one value.
    fn copier(&mut self, ty: TypeId) -> String {
        self.need_copy_in(ty);
        format!("(v) => {}", self.copy_text("v", ty))
    }

    fn copy_text(&self, v: &str, ty: TypeId) -> String {
        if !self.facts.is_mutable(ty) {
            return v.to_string();
        }
        match self.p.types.get(ty) {
            Type::Struct(_) => format!("{v}.$copy()"),
            Type::Optional(t) => format!("{v} === null ? null : {}", self.copy_text(v, *t)),
            Type::Tuple(ts) => {
                let items: Vec<String> = ts.iter().enumerate().map(|(i, t)| self.copy_text(&format!("{v}[{i}]"), *t)).collect();
                format!("[{}]", items.join(", "))
            }
            _ => v.to_string(),
        }
    }

    fn use_set(&mut self, ty: TypeId) {
        if let Type::Struct(id) = self.p.types.get(ty) {
            self.replaced.insert(*id);
        }
    }

    // ---------------------------------------------------------------- module

    fn module(mut self, options: &JsOptions) -> JsOutput {
        let p = self.p;
        let mut funcs = String::new();
        for (i, f) in p.funcs.iter().enumerate() {
            if !f.is_closure {
                funcs.push_str(&self.function(FuncId(i as u32)));
            }
        }
        let (exports, dts) = self.exports();
        // Everything below only looks at what the functions asked for.
        let main = self.funcs[p.main.0 as usize].clone();
        let start = if options.lib {
            let flush = if self.used.contains("$print") { "$flush();\n" } else { "" };
            format!("{}({main});\n{flush}", self.rt("$runLibrary"))
        } else {
            format!("{}({main});\n", self.rt("$run"))
        };
        let classes = self.class_decls();
        let externs = self.extern_decls();
        let globals = self.global_decls();
        let selected = runtime::select(&self.used);

        let mut out = String::from("// Generated by the WeaR compiler. https://github.com/RidTheWann/WeaR-Lang-Project\n\"use strict\";\n");
        if runtime::mentions(&selected, "$files") {
            let files: Vec<String> = self.files.iter().map(|f| js::quote(&self.map.file(*f).path)).collect();
            let _ = writeln!(out, "const $files = [{}];", files.join(", "));
        }
        out.push_str(&selected);
        if self.astral && runtime::mentions(&selected, "$astral") {
            out.push_str("$astral = true;\n");
        }
        let constants: String = self.constants.iter().map(|c| format!("{c}\n")).collect();
        for part in [classes, externs, constants, globals, funcs] {
            if !part.is_empty() {
                out.push('\n');
                out.push_str(&part);
            }
        }
        out.push('\n');
        out.push_str(&exports);
        out.push_str(&start);
        JsOutput { code: out, dts }
    }

    fn function(&mut self, id: FuncId) -> String {
        let name = self.funcs[id.0 as usize].clone();
        self.names.open_scope();
        let mut fx = Fx::new(self, id, 1);
        let params = fx.params();
        fx.body();
        let body = std::mem::take(&mut fx.out);
        self.names.close_scope();
        if body.is_empty() {
            return format!("function {name}({params}) {{}}\n");
        }
        format!("function {name}({params}) {{\n{body}}}\n")
    }

    /// Value of a field before anything is assigned: keeps one hidden class per WeaR class and lets
    /// V8 know early which kind of value a field holds.
    fn blank(&self, ty: TypeId) -> String {
        match self.p.types.get(ty) {
            Type::Int(_) | Type::Float(_) | Type::Ptr => "0".into(),
            Type::Bool => "false".into(),
            Type::Str => "\"\"".into(),
            Type::Enum(id) if self.p.enums[id.0 as usize].is_plain() => "0".into(),
            _ => "null".into(),
        }
    }

    fn class_decls(&mut self) -> String {
        let p = self.p;
        let mut out = String::new();
        let mut done = vec![false; p.classes.len()];
        for i in 0..p.classes.len() {
            if self.mentioned[i] {
                self.class_decl(i, &mut done, &mut out);
            }
        }
        for (i, s) in p.structs.iter().enumerate() {
            let id = StructId(i as u32);
            let name = &self.structs[i];
            let fields = property_names(&s.fields);
            let params = parameter_names(&fields);
            let _ = writeln!(out, "class {name} {{\n  constructor({}) {{", params.join(", "));
            for (f, v) in fields.iter().zip(&params) {
                let _ = writeln!(out, "    this.{f} = {v};");
            }
            out.push_str("  }\n");
            if self.copied.contains(&id) {
                let items: Vec<String> =
                    s.fields.iter().zip(&fields).map(|(f, n)| self.copy_text(&format!("this.{n}"), f.ty)).collect();
                let _ = writeln!(out, "  $copy() {{\n    return new {name}({});\n  }}", items.join(", "));
            }
            if self.replaced.contains(&id) {
                out.push_str("  $set(v) {\n");
                for (n, f) in fields.iter().zip(&s.fields) {
                    let nested = matches!(p.types.get(f.ty), Type::Struct(id) if self.replaced.contains(id));
                    let v = if nested { format!("{}(this.{n}, v.{n})", self.rt("$put")) } else { format!("v.{n}") };
                    let _ = writeln!(out, "    this.{n} = {v};");
                }
                out.push_str("  }\n");
            }
            out.push_str("}\n");
        }
        for (i, e) in p.enums.iter().enumerate() {
            if e.is_plain() {
                continue;
            }
            // One hidden class for all variants, so that matching stays monomorphic.
            let slots = e.variants.iter().map(|v| v.fields.len()).max().unwrap_or(0);
            let params: Vec<String> = (0..slots).map(|i| format!("_{i}")).collect();
            let name = &self.enums[i];
            let _ = writeln!(out, "class {name} {{\n  constructor(tag, {}) {{\n    this.tag = tag;", params.join(", "));
            for s in &params {
                let _ = writeln!(out, "    this.{s} = {s};");
            }
            out.push_str("  }\n}\n");
            for ((id, variant), single) in &self.singletons {
                if id.0 as usize == i {
                    let _ = writeln!(out, "const {single} = new {name}({variant});");
                }
            }
        }
        out
    }

    fn class_decl(&mut self, i: usize, done: &mut [bool], out: &mut String) {
        if std::mem::replace(&mut done[i], true) {
            return;
        }
        let p = self.p;
        let class = &p.classes[i];
        if let Some(base) = class.base {
            self.class_decl(base.0 as usize, done, out);
        }
        let name = self.classes[i].clone();
        let root = i == p.error_class.0 as usize;
        let inherited = class.base.map_or(0, |b| p.classes[b.0 as usize].fields.len());
        let extends = match class.base {
            Some(b) => format!(" extends {}", self.classes[b.0 as usize]),
            // Gives errors a JavaScript stack.
            None if root => " extends Error".into(),
            None => String::new(),
        };
        let _ = writeln!(out, "class {name}{extends} {{");
        let fields = property_names(&class.fields);
        if inherited < fields.len() || (root && class.base.is_none()) {
            out.push_str("  constructor() {\n");
            if !extends.is_empty() {
                out.push_str("    super();\n");
            }
            for (f, n) in class.fields.iter().zip(&fields).skip(inherited) {
                let _ = writeln!(out, "    this.{n} = {};", self.blank(f.ty));
            }
            out.push_str("  }\n");
        }
        for (slot, method) in class.vtable.iter().enumerate() {
            let same = class.base.and_then(|b| p.classes[b.0 as usize].vtable.get(slot).copied().flatten());
            let Some(f) = method.filter(|f| Some(*f) != same) else { continue };
            let params: Vec<String> = (1..p.funcs[f.0 as usize].params.len()).map(|i| format!("a{i}")).collect();
            let args: String = params.iter().map(|a| format!(", {a}")).collect();
            let _ = writeln!(
                out,
                "  {}({}) {{\n    return {}(this{args});\n  }}",
                self.slots[slot],
                params.join(", "),
                self.funcs[f.0 as usize]
            );
        }
        out.push_str("}\n");
        let mut ancestor = Some(ClassId(i as u32));
        while let Some(c) = ancestor.filter(|c| *c != p.error_class) {
            ancestor = p.classes[c.0 as usize].base;
        }
        if ancestor.is_some() {
            let _ = writeln!(out, "{name}.prototype.name = {};", js::quote(&class.name));
        }
        if self.class_names {
            let _ = writeln!(out, "{name}.prototype.$name = {};", js::quote(&class.name));
        }
    }

    fn global_decls(&mut self) -> String {
        let p = self.p;
        let mut out = String::new();
        for (g, name) in p.globals.iter().zip(self.globals.clone()) {
            if g.needs_check {
                let _ = writeln!(out, "let {name};");
            } else {
                let _ = writeln!(out, "let {name} = {};", self.zero(g.ty));
            }
        }
        out
    }

    /// The value a global has before its first assignment.
    fn zero(&mut self, ty: TypeId) -> String {
        let p = self.p;
        match p.types.get(ty) {
            Type::List(_) => "[]".into(),
            Type::Dict(key, _) | Type::Set(key) => {
                let class = self.rt(if matches!(p.types.get(ty), Type::Set(_)) { "$Set" } else { "$Dict" });
                format!("new {class}({})", self.key_ops(*key).unwrap_or_else(|| "null".into()))
            }
            Type::Struct(s) => {
                let fields: Vec<String> = p.structs[s.0 as usize].fields.iter().map(|f| self.zero(f.ty)).collect();
                format!("new {}({})", self.structs[s.0 as usize], fields.join(", "))
            }
            Type::Tuple(ts) => format!("[{}]", ts.iter().map(|t| self.zero(*t)).collect::<Vec<_>>().join(", ")),
            _ => self.blank(ty),
        }
    }
}

/// Distinct property names for fields; two fields only meet after replacing invalid characters.
fn property_names(fields: &[Field]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(fields.len());
    for f in fields {
        let mut name = names::property(&f.name);
        while out.contains(&name) {
            name.push('$');
        }
        out.push(name);
    }
    out
}

/// Properties may be called `default` or `new`, parameters may not.
fn parameter_names(fields: &[String]) -> Vec<String> {
    let mut names = Names::new();
    names.open_scope();
    fields.iter().map(|f| names.local(f)).collect()
}

/// One property name per virtual method. Overloads and unrelated methods of the same name differ.
fn method_names(p: &Program) -> Vec<String> {
    let mut taken = BTreeSet::new();
    for c in &p.classes {
        taken.extend(property_names(&c.fields));
    }
    // Methods that JavaScript itself calls.
    taken.extend(["constructor", "toString", "valueOf", "toJSON", "then", "name", "stack", "$name"].map(String::from));
    p.slots
        .iter()
        .map(|s| {
            let base = names::property(&s.name);
            let name = if taken.contains(&base) {
                (1..).map(|n| format!("{base}${n}")).find(|n| !taken.contains(n)).unwrap_or(base)
            } else {
                base
            };
            taken.insert(name.clone());
            name
        })
        .collect()
}
