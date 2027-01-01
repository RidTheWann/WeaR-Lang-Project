//! Everything at the border of the program: entry point, foreign functions, exports, the C header and
//! the JavaScript glue described in `docs/spec/WASM_GLUE.md`.

use crate::lower::{c_string, func_name, signature, Unit};
use crate::types::{c_int, class_names, ident};
use crate::walk::{self, Node};
use crate::{COptions, CTarget, RUNTIME_C, RUNTIME_H, RUNTIME_OBJ};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::rc::Rc;
use wear_ir::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

/// The extern is called through its JavaScript implementation.
fn uses_js(x: &Extern, wasm: bool) -> bool {
    wasm && x.js.is_some()
}

/// Symbol of a function that belongs to the WeaR runtime or to native code of a standard module.
fn runtime_symbol(x: &Extern) -> Option<&str> {
    x.c.as_deref().filter(|c| c.starts_with("wr_"))
}

/// C name by which generated code calls an extern.
pub fn extern_name(x: &Extern, id: ExternId, wasm: bool) -> String {
    match runtime_symbol(x) {
        Some(c) if !uses_js(x, wasm) => c.to_string(),
        _ => format!("X{}_{}", id.0, ident(&x.name)),
    }
}

/// `name` is followed by a parenthesis somewhere in a C file.
fn mentions(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(i, _)| {
        text[i + name.len()..].starts_with('(')
            && !text[..i].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
    })
}

pub struct Host<'a> {
    pub u: &'a Unit<'a>,
    pub options: &'a COptions,
}

/// How a value crosses to JavaScript: wasm type and kind name.
struct Abi {
    c: String,
    kind: String,
}

/// `grow = lambda x: x * scale` is a function with a name too.
fn is_lambda(f: &Func) -> bool {
    f.called.as_deref() == Some("<lambda>")
}

impl Host<'_> {
    fn p(&self) -> &Program {
        self.u.p
    }

    fn wasm(&self) -> bool {
        self.options.target == CTarget::Wasm
    }

    // ----------------------------------------------------------- C interface

    /// C type of a value in the interface of a native library or function.
    fn c_abi(&self, t: TypeId, result: bool) -> Option<String> {
        Some(match self.p().types.get(t) {
            Type::Unit if result => "void".into(),
            Type::Bool => "bool".into(),
            Type::Int(k) => c_int(*k).into(),
            Type::Float(FloatKind::F64) => "double".into(),
            Type::Float(FloatKind::F32) => "float".into(),
            Type::Str => "const char *".into(),
            Type::Ptr => "void *".into(),
            _ => return None,
        })
    }

    /// Wasm type and kind of a value that JavaScript sees. `argument`: it goes from wasm to JavaScript.
    fn js_abi(&self, t: TypeId, argument: bool) -> Option<Abi> {
        let (c, kind) = match self.p().types.get(t) {
            Type::Unit if !argument => ("void", "void"),
            Type::Bool => ("int32_t", "bool"),
            Type::Int(IntKind::I64) => ("int64_t", "i64"),
            Type::Int(IntKind::U64) => ("uint64_t", "u64"),
            Type::Int(k) => (if k.signed() { "int32_t" } else { "uint32_t" }, k.name()),
            Type::Float(FloatKind::F64) => ("double", "f64"),
            Type::Float(FloatKind::F32) => ("float", "f32"),
            Type::Str => ("wr_str *", "str"),
            Type::JsVal => ("int32_t", "jsval"),
            Type::Func { .. } if argument => return self.closure_abi(t),
            _ => return None,
        };
        Some(Abi { c: c.into(), kind: format!("\"{kind}\"") })
    }

    fn closure_abi(&self, t: TypeId) -> Option<Abi> {
        let Type::Func { params, ret } = self.p().types.get(t) else { return None };
        let params: Option<Vec<String>> = params.iter().map(|p| Some(self.js_abi(*p, false)?.kind)).collect();
        // The result of a callback goes to JavaScript, but functions are not supported there.
        if matches!(self.p().types.get(*ret), Type::Func { .. }) {
            return None;
        }
        let ret = self.js_abi(*ret, false)?.kind;
        let kind = format!("{{ fn: [{}], ret: {ret}, call: \"{}\" }}", params?.join(", "), self.trampoline(t));
        Some(Abi { c: "wr_closure *".into(), kind })
    }

    /// Name of the export that calls closures of a type.
    fn trampoline(&self, t: TypeId) -> String {
        let Type::Func { params, ret } = self.p().types.get(t) else { unreachable!() };
        let mut name = String::from("wr_call_closure");
        for p in params.iter().chain([ret]) {
            let kind = self.js_abi(*p, false).map_or(String::new(), |a| a.kind);
            let _ = write!(name, "_{}", kind.trim_matches('"'));
        }
        name
    }

    // --------------------------------------------------------------- externs

    pub fn externs(&self, out: &mut String) {
        for (i, x) in self.p().externs.iter().enumerate() {
            let id = ExternId(i as u32);
            let name = extern_name(x, id, self.wasm());
            let done = if uses_js(x, self.wasm()) {
                self.js_extern(out, x, id, &name)
            } else if let Some(symbol) = runtime_symbol(x) {
                self.runtime_extern(out, x, symbol)
            } else if let Some(symbol) = &x.c {
                self.c_extern(out, x, symbol, id, &name)
            } else {
                None
            };
            if done.is_none() {
                // Reported properly by `check`; this only keeps the C compiler from guessing.
                let _ = writeln!(out, "#error \"extern function {} cannot be used on this target\"", ident(&x.name));
            }
        }
    }

    fn runtime_extern(&self, out: &mut String, x: &Extern, symbol: &str) -> Option<()> {
        if mentions(RUNTIME_H, symbol) || mentions(RUNTIME_OBJ, symbol) {
            return Some(());
        }
        let t = self.u.t;
        let c = |ty: TypeId| if ty == TypeTable::STR { "const wr_str *".to_string() } else { t.c(ty) };
        let params: Vec<String> = x.params.iter().map(|p| c(*p)).collect();
        let params = if params.is_empty() { "void".into() } else { params.join(", ") };
        let storage = if mentions(RUNTIME_C, symbol) { "static " } else { "" };
        let _ = writeln!(out, "{storage}{};", t.decl(x.ret, &format!("{symbol}({params})")));
        Some(())
    }

    /// Prototype under a private name, so it cannot contradict a system header, and a function that
    /// converts strings.
    fn c_extern(&self, out: &mut String, x: &Extern, symbol: &str, id: ExternId, name: &str) -> Option<()> {
        if self.wasm() || !symbol.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$') {
            return None;
        }
        let t = self.u.t;
        let abi: Option<Vec<String>> = x.params.iter().map(|p| self.c_abi(*p, false)).collect();
        let (abi, ret) = (abi?, self.c_abi(x.ret, true)?);
        let list = if abi.is_empty() { "void".into() } else { abi.join(", ") };
        let _ = writeln!(out, "extern {ret} x{}_c({list}) WR_SYMBOL(\"{symbol}\");", id.0);
        let params: Vec<String> = x.params.iter().enumerate().map(|(i, p)| t.decl(*p, &format!("a{i}"))).collect();
        let args: Vec<String> = x
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| if *p == TypeTable::STR { format!("a{i}->data") } else { format!("a{i}") })
            .collect();
        let call = format!("x{}_c({})", id.0, args.join(", "));
        let unit = x.ret == TypeTable::UNIT;
        // The function may write to the same terminal through stdio, which has its own buffer.
        let prints = unit
            || symbol.contains("put")
            || symbol.contains("print")
            || x.params.iter().any(|p| matches!(self.p().types.get(*p), Type::Str | Type::Ptr));
        let (before, after) = if prints { ("wr_flush(); ", " wr_flush_stdio();") } else { ("", "") };
        let body = match (unit, x.ret == TypeTable::STR) {
            (true, _) => format!("{before}{call};{after}"),
            (_, true) => format!("{before}wr_str *r = wr_str_from_cstr({call});{after} return r;"),
            _ if after.is_empty() => format!("return {call};"),
            _ => format!("{before}{} = {call};{after} return r;", t.decl(x.ret, "r")),
        };
        let params = if params.is_empty() { "void".into() } else { params.join(", ") };
        let _ = writeln!(out, "WR_INLINE {} {{ {body} }}", t.decl(x.ret, &format!("{name}({params})")));
        Some(())
    }

    /// Unique name of the wasm import.
    fn import_name(&self, id: ExternId) -> String {
        let x = &self.p().externs[id.0 as usize];
        let same = self.p().externs.iter().filter(|y| y.js.is_some() && y.name == x.name).count();
        if same > 1 { format!("wr_js_{}_{}", ident(&x.name), id.0) } else { format!("wr_js_{}", ident(&x.name)) }
    }

    fn js_extern(&self, out: &mut String, x: &Extern, id: ExternId, name: &str) -> Option<()> {
        let t = self.u.t;
        let abi: Option<Vec<Abi>> = x.params.iter().map(|p| self.js_abi(*p, true)).collect();
        let (abi, ret) = (abi?, self.js_abi(x.ret, false)?);
        let list: Vec<&str> = abi.iter().map(|a| a.c.as_str()).collect();
        let list = if list.is_empty() { "void".into() } else { list.join(", ") };
        let import = self.import_name(id);
        let _ = writeln!(out, "WR_IMPORT(\"{import}\") extern {} x{}_js({list});", ret.c, id.0);
        let params: Vec<String> = x.params.iter().enumerate().map(|(i, p)| t.decl(*p, &format!("a{i}"))).collect();
        let args: Vec<String> = x
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| match self.p().types.get(*p) {
                Type::JsVal => format!("a{i}->handle"),
                // JavaScript keeps the function as long as it likes.
                Type::Func { .. } => format!("wr_closure_retain(a{i})"),
                _ => format!("a{i}"),
            })
            .collect();
        let call = format!("x{}_js({})", id.0, args.join(", "));
        let params = if params.is_empty() { "void".into() } else { params.join(", ") };
        let _ = writeln!(
            out,
            "WR_INLINE {} {{ {} }}",
            t.decl(x.ret, &format!("{name}({params})")),
            self.js_value(x.ret, &call)
        );
        Some(())
    }

    /// Statement that returns the result of a JavaScript call as a WeaR value.
    fn js_value(&self, t: TypeId, call: &str) -> String {
        match self.p().types.get(t) {
            Type::Unit => format!("{call};"),
            Type::Bool => format!("return {call} != 0;"),
            Type::JsVal => format!("return wr_jsval_new({call});"),
            Type::Int(k) => format!("return ({}){call};", c_int(*k)),
            _ => format!("return {call};"),
        }
    }

    // --------------------------------------------------- calls from JavaScript

    fn callback_types(&self) -> BTreeMap<String, TypeId> {
        let mut found = BTreeMap::new();
        if self.wasm() {
            for x in self.p().externs.iter().filter(|x| x.js.is_some()) {
                for p in x.params.iter().filter(|p| self.closure_abi(**p).is_some()) {
                    found.insert(self.trampoline(*p), *p);
                }
            }
        }
        found
    }

    fn exports(&self) -> impl Iterator<Item = (FuncId, &Func, &str)> {
        let funcs = self.p().funcs.iter().enumerate();
        funcs.filter_map(|(i, f)| Some((FuncId(i as u32), f, f.export.as_deref()?)))
    }

    /// Some call from JavaScript returns a JavaScript value.
    fn returns_jsval(&self) -> bool {
        let is = |t: TypeId| matches!(self.p().types.get(t), Type::JsVal);
        self.wasm()
            && (self.exports().any(|(_, f, _)| is(f.ret))
                || self.callback_types().values().any(
                    |t| matches!(self.p().types.get(*t), Type::Func { ret, .. } if is(*ret)),
                ))
    }

    /// Body of a function that JavaScript calls: `call` with converted arguments `a0..`.
    fn js_entry(&self, out: &mut String, name: &str, first: &str, params: &[TypeId], ret: TypeId, call: &str) -> Option<()> {
        let t = self.u.t;
        let mut list: Vec<String> = if first.is_empty() { vec![] } else { vec![first.to_string()] };
        let (mut before, mut after, mut args) = (String::new(), String::new(), vec![]);
        for (i, p) in params.iter().enumerate() {
            let c = self.js_abi(*p, false)?.c;
            let space = if c.ends_with('*') { "" } else { " " };
            list.push(format!("{c}{space}a{i}"));
            args.push(match self.p().types.get(*p) {
                Type::JsVal => {
                    let _ = writeln!(before, "  wr_jsval *v{i} = wr_jsval_new(a{i});");
                    let _ = writeln!(after, "  wr_jsval_release(v{i});");
                    format!("v{i}")
                }
                Type::Bool => format!("a{i} != 0"),
                Type::Int(k) => format!("({})a{i}", c_int(*k)),
                _ => format!("a{i}"),
            });
        }
        let c = self.js_abi(ret, false)?.c;
        let list = if list.is_empty() { "void".into() } else { list.join(", ") };
        let args = args.join(", ");
        let call = call.replace("$", &args).replace("(c, )", "(c)");
        let unit = ret == TypeTable::UNIT;
        let result = if unit { format!("{call};") } else { format!("{} = {call};", t.decl(ret, "r")) };
        let space = if c.ends_with('*') { "" } else { " " };
        let _ = write!(
            out,
            "WR_EXPORT(\"{name}\") {c}{space}wr_entry_{}({list}) {{\n{before}  {result}\n  if (wr_err) wr_uncaught();\n{after}",
            ident(name)
        );
        match self.p().types.get(ret) {
            Type::Unit => {}
            // The handle belongs to JavaScript, the object may have other owners here.
            Type::JsVal => out.push_str("  int32_t h = wr_js_dup(r->handle);\n  wr_jsval_release(r);\n  return h;\n"),
            _ => out.push_str("  return r;\n"),
        }
        out.push_str("}\n");
        Some(())
    }

    pub fn entries(&self, out: &mut String) {
        if self.returns_jsval() {
            out.push_str("WR_IMPORT(\"wr_js_dup\") extern int32_t wr_js_dup(int32_t);\n");
        }
        for (name, t) in self.callback_types() {
            let Type::Func { params, ret } = self.p().types.get(t) else { unreachable!() };
            self.js_entry(out, &name, "wr_closure *c", params, *ret, &format!("((F{})c->fn)(c, $)", t.0));
        }
        if self.wasm() {
            for (id, f, name) in self.exports() {
                let params: Vec<TypeId> = f.params.iter().map(|l| f.locals[l.0 as usize].ty).collect();
                let call = format!("{}($)", func_name(self.p(), id));
                if self.js_entry(out, name, "", &params, f.ret, &call).is_none() {
                    let _ = writeln!(out, "#error \"exported function {} has unsupported types\"", ident(name));
                }
            }
        } else if self.options.lib {
            self.library(out);
        }
    }

    fn library(&self, out: &mut String) {
        out.push_str(
            "static void wr_start(void) {\n  static bool started;\n  if (WR_LIKELY(started)) return;\n  started = true;\n  \
             wr_rt_init(0, NULL);\n  wr_init_globals();\n",
        );
        let _ = writeln!(out, "  {}();\n}}", func_name(self.p(), self.p().main));
        out.push_str(
            "void wr_entry_free(const char *) WR_SYMBOL(\"wr_free\");\n\
             WR_EXPORT(\"wr_free\") void wr_entry_free(const char *text) {\n  \
             if (text) wr_str_release((wr_str *)(uintptr_t)(text - offsetof(wr_str, data)));\n}\n",
        );
        for (id, f, name) in self.exports() {
            let t = self.u.t;
            let types: Vec<TypeId> = f.params.iter().map(|l| f.locals[l.0 as usize].ty).collect();
            let abi: Option<Vec<String>> = types.iter().map(|p| self.c_abi(*p, false)).collect();
            let (Some(abi), Some(ret)) = (abi, self.c_abi(f.ret, true)) else {
                let _ = writeln!(out, "#error \"exported function {} has unsupported types\"", ident(name));
                continue;
            };
            let list = if abi.is_empty() { "void".into() } else { abi.join(", ") };
            let entry = format!("wr_entry_{}", ident(name));
            let _ = writeln!(out, "{ret} {entry}({list}) WR_SYMBOL(\"{name}\");");
            let params: Vec<String> = abi.iter().enumerate().map(|(i, c)| format!("{c} a{i}")).collect();
            let params = if params.is_empty() { "void".into() } else { params.join(", ") };
            let _ = writeln!(out, "WR_EXPORT(\"{name}\") {ret} {entry}({params}) {{\n  wr_start();");
            let mut args = vec![];
            for (i, p) in types.iter().enumerate() {
                if *p == TypeTable::STR {
                    let _ = writeln!(out, "  wr_str *s{i} = wr_str_from_cstr(a{i});");
                    args.push(format!("s{i}"));
                } else {
                    args.push(format!("a{i}"));
                }
            }
            let call = format!("{}({})", func_name(self.p(), id), args.join(", "));
            let unit = f.ret == TypeTable::UNIT;
            let _ = if unit { writeln!(out, "  {call};") } else { writeln!(out, "  {} = {call};", t.decl(f.ret, "r")) };
            out.push_str("  if (wr_err) wr_uncaught();\n");
            for (i, _) in types.iter().enumerate().filter(|(_, p)| **p == TypeTable::STR) {
                let _ = writeln!(out, "  wr_str_release(s{i});");
            }
            out.push_str("  wr_flush();\n");
            if f.ret == TypeTable::STR {
                out.push_str("  return r->data;\n");
            } else if !unit {
                out.push_str("  return r;\n");
            }
            out.push_str("}\n");
        }
    }

    // ----------------------------------------------------- program start and end

    /// Value of a global variable that can be read before it was assigned.
    fn natural(&self, t: TypeId) -> String {
        let ty = self.p().types.get(t);
        let all = |ts: Vec<TypeId>| {
            let parts: Vec<String> = ts.iter().map(|t| self.natural(*t)).collect();
            format!("({}){{{}}}", self.u.t.c(t), if parts.is_empty() { "0".into() } else { parts.join(", ") })
        };
        match ty {
            Type::Str => self.u.lits.borrow_mut().string(&Rc::from("")),
            Type::List(_) => format!("L{}_new(0)", t.0),
            Type::Dict(..) => format!("D{}_new()", t.0),
            Type::Set(_) => format!("H{}_new()", t.0),
            Type::Tuple(ts) => all(ts.clone()),
            Type::Struct(s) => all(self.p().structs[s.0 as usize].fields.iter().map(|f| f.ty).collect()),
            _ => self.u.t.zero(t),
        }
    }

    pub fn globals(&self, out: &mut String) {
        for g in &self.p().globals {
            let _ = writeln!(out, "static {};", self.u.t.decl(g.ty, &format!("G_{}", g.symbol)));
            if g.needs_check && !self.u.t.is_ptr(g.ty) {
                let _ = writeln!(out, "static bool G_{}_set;", g.symbol);
            }
        }
    }

    /// Pages and other programs may call into this one after `main` returned.
    fn outlives_main(&self) -> bool {
        self.options.lib || self.wasm() && (self.exports().next().is_some() || !self.callback_types().is_empty())
    }

    pub fn start(&self, out: &mut String) {
        let t = self.u.t;
        out.push_str("static void wr_init_globals(void) {\n");
        for g in self.p().globals.iter().filter(|g| !g.needs_check && t.is_rc(g.ty)) {
            let _ = writeln!(out, "  G_{} = {};", g.symbol, self.natural(g.ty));
        }
        out.push_str("}\n");
        if self.options.lib && !self.wasm() {
            return;
        }
        let main = func_name(self.p(), self.p().main);
        let body = if self.outlives_main() {
            format!("  wr_init_globals();\n  {main}();\n  wr_flush();\n")
        } else {
            out.push_str("static void wr_drop_globals(void) {\n  wr_ending = true;\n");
            // `__del__` can still look at globals, so what it cannot be part of goes last, and a variable is
            // cleared before its value goes away.
            let globals = self.p().globals.iter().rev().filter(|g| t.is_rc(g.ty));
            let (first, last): (Vec<_>, Vec<_>) = globals.partition(|g| t.observable[g.ty.0 as usize]);
            for g in first.into_iter().chain(last) {
                let decl = t.decl(g.ty, "v");
                let unset = if g.needs_check && !t.is_ptr(g.ty) { format!("G_{}_set = false; ", g.symbol) } else { String::new() };
                let _ = writeln!(out, "  {{ {decl} = G_{0}; {unset}G_{0} = {1}; {2}(v); }}", g.symbol, self.end_value(g), t.release(g.ty));
            }
            for g in self.p().globals.iter().rev().filter(|g| t.is_rc(g.ty) && !g.needs_check) {
                let _ = writeln!(out, "  {}(G_{});", t.release(g.ty), g.symbol);
            }
            out.push_str("}\n");
            format!("  wr_init_globals();\n  {main}();\n  wr_drop_globals();\n  wr_rt_finish();\n")
        };
        if self.wasm() {
            let _ = write!(out, "WR_EXPORT(\"wr_main\") void wr_main(void) {{\n  wr_rt_init(0, NULL);\n{body}}}\n");
        } else {
            let _ = write!(out, "int main(int argc, char **argv) {{\n  wr_rt_init(argc, argv);\n{body}  return 0;\n}}\n");
        }
    }

    fn end_value(&self, g: &Global) -> String {
        if g.needs_check { self.u.t.zero(g.ty) } else { self.natural(g.ty) }
    }

    /// File names for panics, class names, and the end of the program when an error leaves it.
    pub fn tables(&self, out: &mut String) {
        let files: Vec<String> = self.u.map.files.iter().map(|f| c_string(&f.path)).collect();
        let files = if files.is_empty() { "\"?\"".to_string() } else { files.join(", ") };
        let _ = writeln!(out, "WR_HIDDEN const char *const wr_files[] = {{ {files} }};");
        let names: Vec<String> = class_names(self.u.t)
            .values()
            .map(|n| format!("(wr_str *)&{}_s", self.u.lits.borrow_mut().string(&Rc::from(n.as_str()))))
            .collect();
        if !names.is_empty() {
            let _ = writeln!(out, "static wr_str *const wr_class_names[] = {{ {} }};", names.join(", "));
        }
        out.push_str("_Noreturn static WR_NOINLINE void wr_uncaught(void) {\n");
        if let Some(report) = self.p().uncaught {
            let _ = writeln!(out, "  wr_obj *e = wr_err;\n  wr_err = NULL;\n  {}(e);", func_name(self.p(), report));
        }
        out.push_str("  wr_exit(1);\n}\n");
    }

    /// Method tables, indexed by class number, and functions used as values.
    pub fn function_tables(&self, out: &mut String) {
        let t = self.u.t;
        for (i, s) in self.p().slots.iter().enumerate() {
            let funcs = crate::effects::implementations(t, SlotId(i as u32), s.class);
            let entries: Vec<String> =
                funcs.iter().map(|f| f.map_or("NULL".into(), |f| func_name(self.p(), f))).collect();
            let params: String = s.params.iter().map(|p| format!(", {}", t.c(*p))).collect();
            let _ = writeln!(
                out,
                "static {} (*const wr_vt{i}[])(wr_obj *{params}) = {{ {} }}; /* {} */",
                t.c(s.ret),
                entries.join(", "),
                s.name.replace("*/", "* /")
            );
        }
        let mut seen = crate::bits::BitSet::default();
        let (mut compared, mut named, mut numbered, mut sorted) = (false, false, false, false);
        for f in &self.p().funcs {
            walk::each_expr(Node::Block(&f.body), &mut |e| match &e.kind {
                ExprKind::FuncRef(g) => {
                    seen.insert(g.0 as usize);
                }
                ExprKind::Builtin(Builtin::SameFn | Builtin::HashFn, _) => compared = true,
                ExprKind::Builtin(Builtin::FnName, _) => named = true,
                ExprKind::Builtin(Builtin::FnIsClass, _) => sorted = true,
                ExprKind::Builtin(Builtin::FnId | Builtin::FnOf, _) => numbered = true,
                _ => {}
            });
        }
        for i in seen.iter() {
            let id = FuncId(i as u32);
            let f = &self.p().funcs[i];
            let types: Vec<TypeId> = f.params.iter().map(|l| f.locals[l.0 as usize].ty).collect();
            let params: String = types.iter().enumerate().map(|(i, p)| format!(", {}", t.decl(*p, &format!("a{i}")))).collect();
            let args: Vec<String> = types
                .iter()
                .enumerate()
                .map(|(n, p)| if self.u.owned[i].contains(n) { format!("{}(a{n})", t.retain(*p)) } else { format!("a{n}") })
                .collect();
            let call = format!("{}({})", func_name(self.p(), id), args.join(", "));
            let s = &f.symbol;
            let _ = writeln!(
                out,
                "static {} {{ (void)c; {}{call}; }}\n\
                 static wr_closure Q_{s} = {{ WR_IMMORTAL, (void (*)(void))Q_{s}_call, NULL }};",
                t.decl(f.ret, &format!("Q_{s}_call(wr_closure *c{params})")),
                if f.ret == TypeTable::UNIT { "" } else { "return " }
            );
        }
        if compared || named || sorted {
            self.wrapped_functions(out);
        }
        if sorted {
            out.push_str("static bool wr_fn_is_class(const wr_closure *c) {\n  c = wr_fn_base(c);\n");
            for (i, f) in self.p().funcs.iter().enumerate().filter(|(_, f)| f.origin.as_ref().is_some_and(|o| o.name.starts_with("class "))) {
                if let Some(test) = Self::is_function(f, i, &seen) {
                    let _ = writeln!(out, "  if ({test}) return true;");
                }
            }
            out.push_str("  return false;\n}\n");
        }
        if compared {
            self.same_function(&seen, out);
        }
        if named {
            self.function_names(&seen, out);
        }
        if numbered {
            self.function_numbers(&seen, out);
        }
    }

    /// Whether the function value `c` stands for this function; `named` are the functions that `FuncRef` mentions.
    fn is_function(f: &Func, i: usize, named: &crate::bits::BitSet) -> Option<String> {
        match f.is_closure {
            true => Some(format!("c->drop == V_{}_drop", f.symbol)),
            false => named.contains(i).then(|| format!("c == &Q_{}", f.symbol)),
        }
    }

    fn function_names(&self, named: &crate::bits::BitSet, out: &mut String) {
        let name = |s: &str| format!("(wr_str *)&{}_s", self.u.lits.borrow_mut().string(&Rc::from(s)));
        out.push_str("static wr_str *wr_fn_name(const wr_closure *c) {\n  c = wr_fn_base(c);\n");
        for (i, f) in self.p().funcs.iter().enumerate() {
            if let (Some(called), Some(test)) = (&f.called, Self::is_function(f, i, named)) {
                let source = f.called_as.map(|n| (n, &f.locals[f.captures[n as usize].0 as usize])).filter(|l| !l.1.boxed);
                if let Some((n, l)) = source {
                    let held = format!("((const V_{} *)c)->c{n}", f.symbol);
                    let held = if l.ty == TypeTable::STR { held } else { format!("wr_fn_name({held})") };
                    let _ = writeln!(out, "  if ({test}) return {held};");
                    continue;
                }
                let _ = writeln!(out, "  if ({test}) return {};", name(called));
            }
        }
        // One that the host made
        let _ = writeln!(out, "  return {};\n}}", name("<function>"));
    }

    /// Functions that need nothing but their code: `named` ones and closures without captured variables.
    fn function_numbers(&self, named: &crate::bits::BitSet, out: &mut String) {
        let (mut ids, mut makers) = (String::new(), String::new());
        for (i, f) in self.p().funcs.iter().enumerate() {
            let s = &f.symbol;
            let (test, new) = match named.contains(i) {
                true => (format!("c == &Q_{s}"), format!("&Q_{s}")),
                false if f.is_closure && f.captures.is_empty() => (format!("c->drop == V_{s}_drop"), format!("V_{s}_new()")),
                false => continue,
            };
            let nameless = f.origin.is_none() || is_lambda(f);
            let sign = if f.is_closure && nameless && self.reads_variables(f, &mut vec![]) { "-" } else { "" };
            let _ = writeln!(ids, "  if ({test}) return {sign}{};", i + 1);
            let _ = writeln!(makers, "  case {}: return {new};", i + 1);
        }
        let _ = writeln!(
            out,
            "static int64_t wr_fn_id(const wr_closure *c) {{\n  (void)c;\n{ids}  return 0;\n}}\n\
             static wr_closure *wr_fn_of(int64_t id) {{\n  switch (id) {{\n{makers}  default: wr_panic(\"no such function\", 0);\n  }}\n}}"
        );
    }

    /// The function or one in it uses a variable of the program.
    fn reads_variables<'b>(&'b self, f: &'b Func, seen: &mut Vec<&'b str>) -> bool {
        seen.push(&f.symbol);
        let mut inner = vec![];
        let mut found = false;
        walk::each_expr(Node::Block(&f.body), &mut |e| match &e.kind {
            ExprKind::Global(g) => found |= self.p().globals[g.0 as usize].varies,
            ExprKind::Closure { func, .. } => inner.push(&self.p().funcs[func.0 as usize]),
            ExprKind::Call(func, _) => inner.extend(Some(&self.p().funcs[func.0 as usize]).filter(|f| is_lambda(f))),
            _ => {}
        });
        found || inner.into_iter().any(|g| !seen.contains(&&*g.symbol) && self.reads_variables(g, seen))
    }

    /// The function in a closure that only converts arguments and results
    fn wrapped_functions(&self, out: &mut String) {
        out.push_str("static const wr_closure *wr_fn_base(const wr_closure *c) {\n");
        let wrappers = self.p().funcs.iter().filter(|f| f.is_closure && f.origin.as_ref().is_some_and(|o| o.name == wear_ir::WRAPPER));
        let tests: Vec<String> = wrappers.map(|f| format!("  if (c->drop == V_{0}_drop) return wr_fn_base(((const V_{0} *)c)->c0);\n", f.symbol)).collect();
        out.push_str(&tests.concat());
        out.push_str("  return c;\n}\n");
    }

    /// Compares two function values. Closures for the same function or method have the same number.
    fn same_function(&self, named: &crate::bits::BitSet, out: &mut String) {
        let mut origins: Vec<&Origin> = vec![];
        out.push_str("static int wr_fn_origin(const wr_closure *c, const void **object) {\n");
        for (i, f) in self.p().funcs.iter().enumerate() {
            let Some(o) = f.origin.as_ref().filter(|o| o.name != wear_ir::WRAPPER) else { continue };
            let s = &f.symbol;
            let Some(test) = Self::is_function(f, i, named) else { continue };
            let n = origins.iter().position(|x| *x == o).unwrap_or_else(|| {
                origins.push(o);
                origins.len() - 1
            });
            let object = if o.bound { format!("*object = ((const V_{s} *)c)->c0; ") } else { String::new() };
            let _ = writeln!(out, "  if ({test}) {{ {object}return {}; }}", n + 1);
        }
        out.push_str(
            "  return 0;\n}\nstatic bool wr_fn_same(const wr_closure *a, const wr_closure *b) {\n  \
             const void *x = NULL, *y = NULL;\n  \
             a = wr_fn_base(a);\n  \
             b = wr_fn_base(b);\n  \
             if (a == b) return true;\n  \
             int n = wr_fn_origin(a, &x);\n  \
             return n && n == wr_fn_origin(b, &y) && x == y;\n}\n\
             static int64_t wr_fn_hash(const wr_closure *a) {\n  \
             a = wr_fn_base(a);\n  \
             const void *x = a;\n  \
             int n = wr_fn_origin(a, &x);\n  \
             if (n && x == a) x = NULL;\n  \
             return wr_hash_combine(n, wr_hash_i64((int64_t)(uintptr_t)x));\n}\n",
        );
    }

    // ---------------------------------------------------------- companion files

    pub fn header(&self) -> Option<String> {
        if self.wasm() || !self.options.lib || self.exports().next().is_none() {
            return None;
        }
        let mut out = String::from(
            "/* Functions exported by a WeaR library. */\n#pragma once\n#include <stdbool.h>\n#include <stdint.h>\n\n\
             #ifdef __cplusplus\nextern \"C\" {\n#endif\n\n\
             /* Releases a text returned by one of the functions below. */\nvoid wr_free(const char *text);\n\n",
        );
        for (_, f, name) in self.exports() {
            let (Some(ret), Some(params)) = (
                self.c_abi(f.ret, true),
                f.params
                    .iter()
                    .map(|l| {
                        let l = &f.locals[l.0 as usize];
                        let c = self.c_abi(l.ty, false)?;
                        let space = if c.ends_with('*') { "" } else { " " };
                        // A trailing underscore keeps parameter names apart from C and C++ keywords.
                        let name = ident(&l.name);
                        let name = if is_c_keyword(&name) { format!("{name}_") } else { name };
                        Some(format!("{c}{space}{name}"))
                    })
                    .collect::<Option<Vec<_>>>(),
            ) else {
                continue;
            };
            let space = if ret.ends_with('*') { "" } else { " " };
            let params = if params.is_empty() { "void".into() } else { params.join(", ") };
            let _ = writeln!(out, "{ret}{space}{name}({params});");
        }
        out.push_str("\n#ifdef __cplusplus\n}\n#endif\n");
        Some(out)
    }

    pub fn glue(&self) -> Option<String> {
        if !self.wasm() {
            return None;
        }
        let mut imports = String::new();
        for (i, x) in self.p().externs.iter().enumerate() {
            let Some(js) = &x.js else { continue };
            let params: Option<Vec<String>> = x.params.iter().map(|p| Some(self.js_abi(*p, true)?.kind)).collect();
            let (Some(params), Some(ret)) = (params, self.js_abi(x.ret, false)) else { continue };
            let args: Vec<String> = (0..x.params.len()).map(|i| format!("a{i}")).collect();
            let args = args.join(", ");
            // A path like `console.log` is called directly, which keeps its `this`.
            let call = if js.split('.').all(is_js_name) {
                format!("({args}) => {js}({args})")
            } else {
                format!("((f) => ({args}) => (f ??= ({js}))({args}))()")
            };
            let _ = writeln!(
                imports,
                "    {}: {{ call: {call}, params: [{}], ret: {} }},",
                self.import_name(ExternId(i as u32)),
                params.join(", "),
                ret.kind
            );
        }
        if self.returns_jsval() {
            // A second handle for the same value.
            imports.push_str("    wr_js_dup: { call: (v) => v, params: [\"jsval\"], ret: \"jsval\" },\n");
        }
        let mut exports = String::new();
        for (_, f, name) in self.exports() {
            let kind = |t: TypeId| self.js_abi(t, false).map(|a| a.kind);
            let params: Option<Vec<String>> = f.params.iter().map(|l| kind(f.locals[l.0 as usize].ty)).collect();
            if let (Some(params), Some(ret)) = (params, kind(f.ret)) {
                let _ = writeln!(exports, "    {name}: {{ params: [{}], ret: {ret} }},", params.join(", "));
            }
        }
        if imports.is_empty() && exports.is_empty() {
            return None;
        }
        Some(format!("{{\n  imports: (rt) => ({{\n{imports}  }}),\n  exports: {{\n{exports}  }},\n}}"))
    }

    // ------------------------------------------------------------- diagnostics

    pub fn check(&self) -> Vec<Diag> {
        let mut diags = vec![];
        for (i, x) in self.p().externs.iter().enumerate() {
            let js = uses_js(x, self.wasm());
            let span = self.first_call(ExternId(i as u32));
            let name = &x.name;
            if !js && (x.c.is_none() || self.wasm() && runtime_symbol(x).is_none()) {
                let (en, id) = if self.wasm() { ("wasm", "wasm") } else { ("native code", "kode native") };
                diags.push(Diag::error(
                    span,
                    format!("extern function '{name}' has no implementation for {en}"),
                    format!("fungsi luar '{name}' tidak punya implementasi untuk {id}"),
                ));
                continue;
            }
            if !js && runtime_symbol(x).is_some() {
                continue;
            }
            let ok = |t: TypeId, arg: bool| if js { self.js_abi(t, arg).is_some() } else { self.c_abi(t, !arg).is_some() };
            if !x.params.iter().all(|p| ok(*p, true)) || !ok(x.ret, false) {
                diags.push(Diag::error(
                    span,
                    format!("a type in the signature of extern function '{name}' cannot be passed to the host"),
                    format!("salah satu tipe pada tanda tangan fungsi luar '{name}' tidak bisa dikirim ke luar"),
                ));
            }
        }
        if self.wasm() || self.options.lib {
            for (_, f, name) in self.exports() {
                let mut types = f.params.iter().map(|l| f.locals[l.0 as usize].ty);
                let ok = |t: TypeId, ret: bool| {
                    if self.wasm() { self.js_abi(t, false).is_some() } else { self.c_abi(t, ret).is_some() }
                };
                if !types.all(|t| ok(t, false)) || !ok(f.ret, true) {
                    diags.push(
                        Diag::error(
                            f.span,
                            format!("a type in the signature of exported function '{name}' cannot be passed to the host"),
                            format!("salah satu tipe pada tanda tangan fungsi ekspor '{name}' tidak bisa dikirim ke luar"),
                        )
                        .help(
                            "exported functions can use numbers, bool and str",
                            "fungsi ekspor bisa memakai angka, bool dan str",
                        ),
                    );
                }
                let taken = if self.wasm() { name == "memory" } else { is_c_keyword(name) || is_c_library(name) };
                if taken || name.starts_with("wr_") {
                    let (en, id) = if self.wasm() {
                        ("the module exports something else with this name", "modulnya sudah mengekspor hal lain dengan nama ini")
                    } else if is_c_library(name) {
                        ("the C library already has a function with this name", "pustaka C sudah punya fungsi dengan nama ini")
                    } else {
                        ("this name has a meaning in C or in the WeaR runtime", "nama ini punya arti di C atau di runtime WeaR")
                    };
                    let kind = if self.wasm() { "wasm" } else { "C" };
                    diags.push(
                        Diag::error(
                            f.span,
                            format!("'{name}' cannot be the name of an exported {kind} function"),
                            format!("'{name}' tidak bisa menjadi nama fungsi {kind} yang diekspor"),
                        )
                        .help(format!("{en}: choose another one"), format!("{id}: pilih nama lain")),
                    );
                }
            }
        }
        diags
    }

    fn first_call(&self, id: ExternId) -> Span {
        let mut span = None;
        for f in &self.p().funcs {
            walk::each_expr(Node::Block(&f.body), &mut |e| {
                if matches!(e.kind, ExprKind::CallExtern(x, _) if x == id) {
                    span.get_or_insert(e.span);
                }
            });
        }
        span.unwrap_or_default()
    }

    pub fn prototypes(&self, out: &mut String) {
        for i in 0..self.p().funcs.len() {
            let _ = writeln!(out, "static {};", signature(self.u.t, FuncId(i as u32), &|i| format!("a{i}")));
        }
    }
}

fn is_js_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// Functions of the C library. One of ours with such a name would be called instead, also by the runtime.
fn is_c_library(s: &str) -> bool {
    const NAMES: &str = "\
        _Exit _exit abort abs accept acos acosh aligned_alloc asctime asin asinh at_quick_exit atan atan2 atanh atexit \
        atof atoi atol atoll bind bsearch calloc cbrt ceil clearerr clock clock_gettime close connect copysign cos cosh \
        ctime difftime div dlopen dlsym erf erfc exit exp exp2 expm1 fabs fclose fcntl fdim fdopen feof ferror fflush \
        fgetc fgetpos fgets floor fma fmax fmin fmod fopen fprintf fputc fputs fread free freeaddrinfo freopen frexp \
        fscanf fseek fsetpos fstat ftell fwrite getaddrinfo getc getchar getenv getpid getrlimit gets gmtime hypot ilogb \
        isalnum isalpha isatty isblank iscntrl isdigit isgraph islower isprint ispunct isspace isupper isxdigit labs \
        ldexp ldiv lgamma listen llabs lldiv llrint llround localtime log log10 log1p log2 logb longjmp lrint lround \
        lseek malloc mblen mbstowcs mbtowc memchr memcmp memcpy memmove memset mkdir mktime mmap modf munmap nan \
        nanosleep nearbyint nextafter open opendir perror poll pow printf putc putchar puts qsort quick_exit raise rand \
        read readdir realloc recv remainder remove remquo rename rewind rint rmdir round scalbn scanf select send setbuf \
        setjmp setrlimit setsockopt setvbuf shutdown sigaction sigaltstack sigemptyset signal sin sinh sleep snprintf \
        socket sprintf sqrt srand sscanf stat strcat strchr strcmp strcoll strcpy strcspn strerror strftime strlen \
        strncat strncmp strncpy strpbrk strrchr strspn strstr strtod strtof strtok strtol strtold strtoll strtoul \
        strtoull strxfrm system tan tanh tgamma time tmpfile tmpnam tolower toupper trunc ungetc unlink usleep vfprintf \
        vprintf vsnprintf vsprintf wcstombs wctomb write";
    NAMES.split(' ').any(|n| n == s)
}

fn is_c_keyword(s: &str) -> bool {
    const WORDS: &[&str] = &[
        "alignas", "alignof", "and", "asm", "auto", "bool", "break", "case", "catch", "char", "class", "const", "constexpr",
        "continue", "default", "delete", "do", "double", "else", "enum", "explicit", "export", "extern", "false", "float", "for",
        "friend", "goto", "if", "inline", "int", "long", "mutable", "namespace", "new", "noexcept", "not", "nullptr", "operator",
        "or", "private", "protected", "public", "register", "restrict", "return", "short", "signed", "sizeof", "static",
        "static_assert", "struct", "switch", "template", "this", "throw", "true", "try", "typedef", "typeid", "typename", "union",
        "unsigned", "using", "virtual", "void", "volatile", "while", "xor", "main",
    ];
    WORDS.contains(&s)
}
