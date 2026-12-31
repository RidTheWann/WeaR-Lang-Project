//! The border to plain JavaScript: foreign functions, callbacks, exports and their type declarations.

use crate::js::{prec, Js, Kind};
use crate::names::{identifier, Names};
use crate::{js, property_names, Cx};
use std::collections::BTreeMap;
use std::fmt::Write;
use wear_ir::*;

/// How to call a foreign function.
pub enum Callee {
    /// `a.b.c`: looked up at every call, so that `this` is right and the global may appear late.
    Path(String),
    /// Module level constant with the value of the expression.
    Constant { name: String, text: String, lazy: bool },
    /// Declared for C only. Sema reports calls of such functions.
    Missing(String),
}

/// Splits JavaScript source into identifiers (outside of strings and comments, not after a dot).
fn global_identifiers(text: &str) -> Vec<&str> {
    let mut out = vec![];
    let bytes = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 128;
    let mut i = 0;
    let mut after_dot = false;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'"' | b'\'' => {
                i += 1;
                while i < bytes.len() && bytes[i] != c {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = text[i + 2..].find("*/").map_or(bytes.len(), |n| i + 2 + n + 2);
            }
            _ if word(c) => {
                let start = i;
                while i < bytes.len() && word(bytes[i]) {
                    i += 1;
                }
                if !after_dot && !c.is_ascii_digit() {
                    out.push(&text[start..i]);
                }
            }
            _ => i += 1,
        }
        // `...rest` is no member access.
        after_dot = c == b'.' && !text[..i].ends_with("..");
    }
    out
}

/// Whether the text is an arrow function or a `function` expression, which cannot fail to evaluate.
fn is_function(text: &str) -> bool {
    let text = text.trim_start();
    let text = text.strip_prefix("async").map_or(text, str::trim_start);
    if let Some(rest) = text.strip_prefix("function") {
        // Not `function () {}()`.
        return !rest.trim_end().ends_with(')');
    }
    let rest = if text.starts_with('(') {
        let mut depth = 0;
        let end = text.char_indices().find(|&(_, c)| {
            depth += match c {
                '(' => 1,
                ')' => -1,
                _ => 0,
            };
            depth == 0
        });
        match end {
            Some((i, _)) => &text[i + 1..],
            None => return false,
        }
    } else {
        text.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_' || c == '$')
    };
    rest.trim_start().starts_with("=>")
}

pub fn callees(p: &Program, names: &mut Names) -> Vec<Callee> {
    let is_path = |t: &str| t.split('.').all(js::is_identifier);
    for e in &p.externs {
        let Some(text) = &e.js else { continue };
        let words = global_identifiers(text);
        if is_path(text.trim()) {
            words.iter().for_each(|w| names.reserve(w));
        } else {
            words.iter().for_each(|w| names.reserve_in_module(w));
        }
    }
    p.externs
        .iter()
        .map(|e| match &e.js {
            Some(text) if is_path(text.trim()) => Callee::Path(text.trim().to_string()),
            Some(text) => Callee::Constant { name: names.module(&e.name), text: text.trim().to_string(), lazy: !is_function(text) },
            None => Callee::Missing(e.name.clone()),
        })
        .collect()
}

impl<'a> Cx<'a> {
    pub fn extern_decls(&mut self) -> String {
        let mut out = String::new();
        for i in 0..self.externs.len() {
            if let Callee::Constant { name, text, lazy } = &self.externs[i] {
                // The expression may end with a comment.
                let end = if text.contains("//") { "\n" } else { "" };
                if *lazy {
                    let line = format!("const {name} = $lazy(() => ({text}{end}));");
                    self.used.insert("$lazy");
                    let _ = writeln!(out, "{line}");
                } else {
                    let _ = writeln!(out, "const {name} = {text}{end};");
                }
            }
        }
        out
    }

    pub fn call_extern(&mut self, id: ExternId, args: &[Js]) -> Js {
        let e = &self.p.externs[id.0 as usize];
        let mut args: Vec<String> = args.iter().zip(&e.params).map(|(a, ty)| self.export_value(&a.arg(), *ty)).collect();
        // The support code of the standard modules (`wear_game.rect`) shows nothing that competes with printed text.
        let shows = self.prints && !matches!(&self.externs[id.0 as usize], Callee::Path(path) if path.starts_with("wear_"));
        if let (true, Some(last)) = (shows, args.last_mut()) {
            *last = format!("{}({last})", self.rt("$flushed"));
        }
        let args = args.join(", ");
        let callee = match &self.externs[id.0 as usize] {
            Callee::Path(path) => path.clone(),
            Callee::Constant { name, .. } => name.clone(),
            Callee::Missing(name) => {
                let text = js::quote(&format!("{name}() is not available on JavaScript"));
                let panic = self.rt("$panic");
                return Js::call(format!("{panic}({text}, 0)"), Kind::Effect);
            }
        };
        let call = match shows && args.is_empty() {
            true => format!("({}(), {callee}())", self.rt("$flush")),
            false => format!("{callee}({args})"),
        };
        let text = self.import_value(&call, e.ret);
        let mut out = Js::call(text, Kind::Effect);
        if out.text.ends_with("| 0") || out.text.ends_with(">>> 0") || out.text.contains(" & ") {
            out = out.with_prec(prec::BIT_OR.min(prec::BIT_AND));
        }
        Js { range: self.type_range(e.ret), ..out }
    }

    // --------------------------------------------------------- conversions

    /// Expression that turns the WeaR value `v` into a plain JavaScript value. Returns `v` itself
    /// when both are the same.
    fn export_value(&mut self, v: &str, ty: TypeId) -> String {
        let p = self.p;
        match p.types.get(ty) {
            Type::List(t) => match self.export_value("x", *t) {
                x if x == "x" => format!("{v}.slice()"),
                x => format!("{v}.map((x) => {x})"),
            },
            Type::Dict(k, x) => {
                let (k, x) = (self.export_value("x", *k), self.export_value("x", *x));
                let f = self.rt("$fromDict");
                format!("{f}({v}, (x) => {k}, (x) => {x})")
            }
            Type::Set(k) => {
                let k = self.export_value("x", *k);
                let f = self.rt("$fromSet");
                format!("{f}({v}, (x) => {k})")
            }
            Type::Tuple(ts) => {
                let items: Vec<String> = ts.iter().enumerate().map(|(i, t)| self.export_value(&format!("t[{i}]"), *t)).collect();
                if items.iter().enumerate().all(|(i, x)| *x == format!("t[{i}]")) {
                    return format!("{v}.slice()");
                }
                format!("((t) => [{}])({v})", items.join(", "))
            }
            Type::Optional(t) => match self.export_value("x", *t) {
                x if x == "x" => v.to_string(),
                x => format!("((x) => x === null ? null : {x})({v})"),
            },
            Type::Struct(id) => {
                let s = &p.structs[id.0 as usize];
                let items: Vec<String> = s
                    .fields
                    .iter()
                    .zip(property_names(&s.fields))
                    .map(|(f, n)| format!("{}: {}", identifier(&f.name), self.export_value(&format!("s.{n}"), f.ty)))
                    .collect();
                format!("((s) => ({{ {} }}))({v})", items.join(", "))
            }
            Type::Func { .. } => {
                let adapter = self.adapter(ty);
                let report = match p.uncaught {
                    Some(f) => format!(", {}, {}", self.error_root(), self.funcs[f.0 as usize]),
                    None => String::new(),
                };
                let f = self.rt("$callback");
                format!("{f}({v}, {adapter}{report})")
            }
            _ => v.to_string(),
        }
    }

    /// Expression that turns a value from JavaScript into the WeaR value of the given type.
    fn import_value(&mut self, v: &str, ty: TypeId) -> String {
        let p = self.p;
        match p.types.get(ty) {
            Type::Int(kind) => {
                let f = self.rt("$toInt");
                let n = format!("{f}({v})");
                match kind {
                    IntKind::I64 => n,
                    IntKind::U64 => format!("{}({n}, 0)", self.rt("$uint")),
                    IntKind::I32 => format!("{n} | 0"),
                    IntKind::U32 => format!("{n} >>> 0"),
                    IntKind::U8 => format!("{n} & 255"),
                    IntKind::U16 => format!("{n} & 65535"),
                    IntKind::I8 => format!("{n} << 24 >> 24"),
                    IntKind::I16 => format!("{n} << 16 >> 16"),
                }
            }
            Type::Float(FloatKind::F64) => format!("Number({v})"),
            Type::Float(FloatKind::F32) => format!("Math.fround({v})"),
            Type::Bool => format!("!!{v}"),
            Type::Str => format!("{}({v})", self.rt("$text")),
            Type::List(t) => {
                let x = self.import_value("x", *t);
                format!("Array.from({v}, (x) => {x})")
            }
            Type::Dict(k, x) => {
                let ops = self.key_ops(*k).unwrap_or_else(|| "null".into());
                let (k, x) = (self.import_value("x", *k), self.import_value("x", *x));
                let f = self.rt("$toDict");
                format!("{f}({v}, (x) => {k}, (x) => {x}, {ops})")
            }
            Type::Set(k) => {
                let ops = self.key_ops(*k).unwrap_or_else(|| "null".into());
                let k = self.import_value("x", *k);
                let f = self.rt("$toSet");
                format!("{f}({v}, (x) => {k}, {ops})")
            }
            Type::Tuple(ts) => {
                let items: Vec<String> = ts.iter().enumerate().map(|(i, t)| self.import_value(&format!("t[{i}]"), *t)).collect();
                format!("((t) => [{}])({v})", items.join(", "))
            }
            Type::Optional(t) => {
                let x = self.import_value("x", *t);
                format!("((x) => x == null ? null : {x})({v})")
            }
            Type::Struct(id) => {
                let s = &p.structs[id.0 as usize];
                let items: Vec<String> =
                    s.fields.iter().map(|f| self.import_value(&format!("s.{}", identifier(&f.name)), f.ty)).collect();
                format!("((s) => new {}({}))({v})", self.structs[id.0 as usize], items.join(", "))
            }
            Type::Func { params, ret } => {
                let names: Vec<String> = (0..params.len()).map(|i| format!("a{i}")).collect();
                let args: Vec<String> = names.iter().zip(params).map(|(n, t)| self.export_value(n, *t)).collect();
                let call = self.import_value(&format!("f({})", args.join(", ")), *ret);
                format!("((f) => ({}) => {call})({v})", names.join(", "))
            }
            // Unit, and references that JavaScript only passes along.
            _ => v.to_string(),
        }
    }

    /// Module level function that converts arguments and result of WeaR functions of one type.
    fn adapter(&mut self, ty: TypeId) -> String {
        if let Some(name) = self.adapters.get(&ty) {
            return name.clone();
        }
        let name = self.names.module("$adapt");
        self.adapters.insert(ty, name.clone());
        let p = self.p;
        if let Type::Func { params, ret } = p.types.get(ty) {
            let names: Vec<String> = (0..params.len()).map(|i| format!("a{i}")).collect();
            let args: Vec<String> = names.iter().zip(params).map(|(n, t)| self.import_value(n, *t)).collect();
            let call = self.export_value(&format!("f({})", args.join(", ")), *ret);
            self.constants.push(format!("const {name} = (f) => ({}) => {call};", names.join(", ")));
        }
        name
    }

    // ------------------------------------------------------------- exports

    /// Export statements and the TypeScript declarations.
    pub fn exports(&mut self) -> (String, Option<String>) {
        let p = self.p;
        let mut out = String::new();
        let mut list = vec![];
        let mut dts = Declarations { p, types: BTreeMap::new() };
        let mut signatures = String::new();
        let prints = self.used.contains("$print");
        for (i, f) in p.funcs.iter().enumerate() {
            let Some(exported) = &f.export else { continue };
            let inner = self.funcs[i].clone();
            self.names.open_scope();
            let names: Vec<String> = f.params.iter().map(|l| self.names.local(&f.locals[l.0 as usize].name)).collect();
            self.names.close_scope();
            let types: Vec<TypeId> = f.params.iter().map(|l| f.locals[l.0 as usize].ty).collect();
            let args: Vec<String> = names.iter().zip(&types).map(|(n, t)| self.import_value(n, *t)).collect();
            let result = self.export_value(&format!("{inner}({})", args.join(", ")), f.ret);
            let params = names.join(", ");
            let outer = if result == format!("{inner}({params})") && !f.raises && !prints && self.adapters.is_empty() {
                inner
            } else {
                let outer = self.names.module(exported);
                let result = if f.raises || prints || !self.adapters.is_empty() {
                    let (enter, root) = (self.rt(if prints { "$enterFlush" } else { "$enter" }), self.error_root());
                    format!("{enter}(() => {result}, {root})")
                } else {
                    result
                };
                let _ = writeln!(out, "function {outer}({params}) {{\n  return {result};\n}}");
                outer
            };
            list.push(if outer == *exported { outer } else { format!("{outer} as {exported}") });
            let ts: Vec<String> = f
                .params
                .iter()
                .zip(&types)
                .map(|(l, t)| format!("{}: {}", identifier(&f.locals[l.0 as usize].name), dts.ts(*t, true)))
                .collect();
            let _ = writeln!(signatures, "export function {exported}({}): {};", ts.join(", "), dts.ts(f.ret, false));
        }
        if list.is_empty() {
            return (String::new(), None);
        }
        let _ = writeln!(out, "export {{ {} }};", list.join(", "));
        let mut text = String::from("// Generated by the WeaR compiler. Lists, dicts, sets and structs are copied.\n");
        dts.types.values().for_each(|t| text.push_str(t));
        text.push_str(&signatures);
        (out, Some(text))
    }
}

struct Declarations<'a> {
    p: &'a Program,
    /// Named types that signatures mention.
    types: BTreeMap<String, String>,
}

impl Declarations<'_> {
    /// TypeScript type. `input`: for a parameter, where more is accepted.
    fn ts(&mut self, ty: TypeId, input: bool) -> String {
        match self.p.types.get(ty) {
            Type::Unit => "void".into(),
            Type::Bool => "boolean".into(),
            Type::Int(_) | Type::Float(_) | Type::Ptr => "number".into(),
            Type::Str => "string".into(),
            Type::JsVal => "any".into(),
            Type::List(t) if input => format!("Iterable<{}>", self.ts(*t, input)),
            Type::List(t) => format!("Array<{}>", self.ts(*t, input)),
            Type::Set(t) if input => format!("Iterable<{}>", self.ts(*t, input)),
            Type::Set(t) => format!("Set<{}>", self.ts(*t, input)),
            Type::Dict(k, v) => {
                let (key, value) = (self.ts(*k, input), self.ts(*v, input));
                if input && *k == TypeTable::STR {
                    format!("Map<{key}, {value}> | Record<string, {value}>")
                } else {
                    format!("Map<{key}, {value}>")
                }
            }
            Type::Tuple(ts) => format!("[{}]", ts.iter().map(|t| self.ts(*t, input)).collect::<Vec<_>>().join(", ")),
            Type::Optional(t) => {
                let inner = self.ts(*t, input);
                let inner = if inner.contains("=>") { format!("({inner})") } else { inner };
                format!("{inner} | null{}", if input { " | undefined" } else { "" })
            }
            Type::Func { params, ret } => {
                // Arguments flow the other way.
                let params: Vec<String> =
                    params.iter().enumerate().map(|(i, t)| format!("a{i}: {}", self.ts(*t, !input))).collect();
                format!("({}) => {}", params.join(", "), self.ts(*ret, input))
            }
            Type::Struct(id) => {
                let s = &self.p.structs[id.0 as usize];
                let name = identifier(&s.symbol);
                if !self.types.contains_key(&name) {
                    self.types.insert(name.clone(), String::new());
                    let fields: Vec<String> =
                        s.fields.iter().map(|f| format!("  {}: {};\n", identifier(&f.name), self.ts(f.ty, false))).collect();
                    self.types.insert(name.clone(), format!("export interface {name} {{\n{}}}\n", fields.concat()));
                }
                name
            }
            Type::Enum(id) if self.p.enums[id.0 as usize].is_plain() => {
                let e = &self.p.enums[id.0 as usize];
                let name = identifier(&e.symbol);
                let doc: Vec<String> = e.variants.iter().enumerate().map(|(i, v)| format!("{i} = {}", v.name)).collect();
                let tags: Vec<String> = (0..e.variants.len()).map(|i| i.to_string()).collect();
                self.types.insert(name.clone(), format!("/** {} */\nexport type {name} = {};\n", doc.join(", "), tags.join(" | ")));
                name
            }
            Type::Class(ClassId(id)) | Type::Weak(ClassId(id)) => {
                let name = identifier(&self.p.classes[*id as usize].symbol);
                self.opaque(name)
            }
            Type::Enum(id) => {
                let name = identifier(&self.p.enums[id.0 as usize].symbol);
                self.opaque(name)
            }
        }
    }

    fn opaque(&mut self, name: String) -> String {
        let text = format!("/** Opaque: only for passing back. */\nexport interface {name} {{\n  readonly __wear: \"{name}\";\n}}\n");
        self.types.insert(name.clone(), text);
        name
    }
}
