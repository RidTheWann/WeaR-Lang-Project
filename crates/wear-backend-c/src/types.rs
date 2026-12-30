//! C representation of WeaR types, reference counting functions, and the type section of the output.
//!
//! Scalars, tuples, structs and optionals of those are C values. Everything else is a pointer to a
//! counted object, and an optional of such a type is the same pointer with NULL for `none`.

use crate::bits::BitSet;
use crate::walk::{self, Node};
use std::collections::BTreeMap;
use std::fmt::Write;
use wear_ir::*;

pub struct Types<'p> {
    pub p: &'p Program,
    /// The type holds references, so copies must be counted.
    pub rc: Vec<bool>,
    /// Every type whose values can be kept alive by a value of this type, itself included.
    pub reach: Vec<BitSet>,
    /// Every value type that contains a value of this type inline, itself included. Changing a part of a
    /// struct changes all of them.
    pub holders: Vec<BitSet>,
    /// The end of a value can be observed (`__del__`, weak references), so it must not come early.
    pub observable: Vec<bool>,
    /// Types that occur in the program.
    pub used: BitSet,
    /// Class numbers, depth first: the subclasses of `c` have the numbers `cid[c]..=last[c]`.
    pub cid: Vec<u32>,
    pub last: Vec<u32>,
    /// The hierarchy has weak references, so objects start with `wr_wobj`.
    pub weak: Vec<bool>,
    /// Payload types of boxed locals.
    pub boxes: BitSet,
}

/// Part of a C identifier made from any source name.
pub fn ident(name: &str) -> String {
    let mut out: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    out.truncate(40);
    out
}

pub fn kind_name(k: IntKind) -> &'static str {
    match k {
        IntKind::I64 => "i64",
        k => k.name(),
    }
}

pub fn c_int(k: IntKind) -> &'static str {
    match k {
        IntKind::I8 => "int8_t",
        IntKind::I16 => "int16_t",
        IntKind::I32 => "int32_t",
        IntKind::I64 => "int64_t",
        IntKind::U8 => "uint8_t",
        IntKind::U16 => "uint16_t",
        IntKind::U32 => "uint32_t",
        IntKind::U64 => "uint64_t",
    }
}

/// Member name of field `i`.
pub fn field_name(i: usize, name: &str) -> String {
    format!("f{i}_{}", ident(name))
}

impl<'p> Types<'p> {
    pub fn new(p: &'p Program) -> Self {
        let n = p.types.len();
        let mut t = Types {
            p,
            rc: vec![false; n],
            reach: vec![BitSet::default(); n],
            holders: vec![BitSet::default(); n],
            observable: vec![false; n],
            used: BitSet::default(),
            cid: vec![0; p.classes.len()],
            last: vec![0; p.classes.len()],
            weak: vec![false; p.classes.len()],
            boxes: BitSet::default(),
        };
        t.number_classes();
        t.find_weak_classes();
        let comps = t.all_components();
        t.compute_rc();
        t.compute_reach(&comps);
        t.compute_holders();
        t.compute_used(&comps);
        t
    }

    pub fn get(&self, t: TypeId) -> &'p Type {
        self.p.types.get(t)
    }

    pub fn is_rc(&self, t: TypeId) -> bool {
        self.rc[t.0 as usize]
    }

    pub fn is_observable(&self, t: TypeId) -> bool {
        self.observable[t.0 as usize]
    }

    fn number_classes(&mut self) {
        let mut children = vec![vec![]; self.p.classes.len()];
        for (i, c) in self.p.classes.iter().enumerate() {
            if let Some(b) = c.base {
                children[b.0 as usize].push(i);
            }
        }
        fn visit(i: usize, children: &[Vec<usize>], next: &mut u32, cid: &mut [u32], last: &mut [u32]) {
            cid[i] = *next;
            *next += 1;
            for &c in &children[i] {
                visit(c, children, next, cid, last);
            }
            last[i] = *next - 1;
        }
        let mut next = 0;
        for (i, c) in self.p.classes.iter().enumerate() {
            if c.base.is_none() {
                visit(i, &children, &mut next, &mut self.cid, &mut self.last);
            }
        }
    }

    pub fn root(&self, mut c: ClassId) -> ClassId {
        while let Some(b) = self.p.classes[c.0 as usize].base {
            c = b;
        }
        c
    }

    fn find_weak_classes(&mut self) {
        let roots: Vec<ClassId> = self
            .p
            .types
            .iter()
            .filter_map(|(_, t)| if let Type::Weak(c) = t { Some(self.root(*c)) } else { None })
            .collect();
        for i in 0..self.weak.len() {
            self.weak[i] = roots.contains(&self.root(ClassId(i as u32)));
        }
    }

    /// Classes in the order of their numbers.
    pub fn classes_by_cid(&self) -> Vec<ClassId> {
        let mut v: Vec<ClassId> = (0..self.p.classes.len() as u32).map(ClassId).collect();
        v.sort_by_key(|c| self.cid[c.0 as usize]);
        v
    }

    pub fn is_subclass(&self, sub: ClassId, base: ClassId) -> bool {
        let (s, b) = (sub.0 as usize, base.0 as usize);
        self.cid[b] <= self.cid[s] && self.cid[s] <= self.last[b]
    }

    /// First field that `c` declares itself.
    pub fn own_fields(&self, c: ClassId) -> usize {
        self.p.classes[c.0 as usize].base.map_or(0, |b| self.p.classes[b.0 as usize].fields.len())
    }

    /// Class that declares field `i` of `c`.
    pub fn field_owner(&self, mut c: ClassId, i: usize) -> ClassId {
        while i < self.own_fields(c) {
            c = self.p.classes[c.0 as usize].base.unwrap();
        }
        c
    }

    /// The mark of object `o` that its constructor came to the end: `__del__` relies on all fields. Only
    /// classes with `__del__` have it.
    pub fn made(&self, mut c: ClassId, o: &str) -> Option<String> {
        let class = |c: ClassId| &self.p.classes[c.0 as usize];
        class(c).del?;
        while let Some(b) = class(c).base.filter(|b| class(*b).del.is_some()) {
            c = b;
        }
        Some(format!("((struct C_{} *){o})->made", class(c).symbol))
    }

    /// What a value of each type owns directly.
    fn all_components(&self) -> Vec<Vec<TypeId>> {
        let p = self.p;
        let mut comps: Vec<Vec<TypeId>> = p
            .types
            .iter()
            .map(|(_, t)| match t {
                Type::List(e) | Type::Set(e) | Type::Optional(e) => vec![*e],
                Type::Dict(k, v) => vec![*k, *v],
                Type::Tuple(ts) => ts.clone(),
                Type::Struct(s) => p.structs[s.0 as usize].fields.iter().map(|f| f.ty).collect(),
                Type::Enum(e) => {
                    p.enums[e.0 as usize].variants.iter().flat_map(|v| v.fields.iter().map(|f| f.ty)).collect()
                }
                // The object may be an instance of any subclass.
                Type::Class(c) => (0..p.classes.len() as u32)
                    .map(ClassId)
                    .filter(|s| self.is_subclass(*s, *c))
                    .flat_map(|s| {
                        let own = p.types.find(&Type::Class(s));
                        own.into_iter().chain(p.classes[s.0 as usize].fields.iter().map(|f| f.ty))
                    })
                    .collect(),
                _ => vec![],
            })
            .collect();
        // A function value owns what the closures of its type capture.
        for f in &p.funcs {
            walk::each_expr(Node::Block(&f.body), &mut |e| {
                if let ExprKind::Closure { func, .. } = &e.kind {
                    let target = &p.funcs[func.0 as usize];
                    comps[e.ty.0 as usize].extend(target.captures.iter().map(|c| target.locals[c.0 as usize].ty));
                }
            });
        }
        comps.iter_mut().for_each(|c| {
            c.sort();
            c.dedup();
        });
        comps
    }

    fn compute_rc(&mut self) {
        // Value types contain other values only by value, so a few passes reach the fixpoint.
        let p = self.p;
        for (id, t) in p.types.iter() {
            self.rc[id.0 as usize] = match t {
                Type::Str
                | Type::List(_)
                | Type::Dict(..)
                | Type::Set(_)
                | Type::Func { .. }
                | Type::Class(_)
                | Type::Weak(_)
                | Type::JsVal => true,
                Type::Enum(e) => !p.enums[e.0 as usize].is_plain(),
                _ => false,
            };
        }
        loop {
            let mut changed = false;
            for (id, t) in p.types.iter() {
                let i = id.0 as usize;
                let holds = match t {
                    Type::Optional(e) => self.is_rc(*e),
                    Type::Tuple(ts) => ts.iter().any(|t| self.is_rc(*t)),
                    Type::Struct(s) => p.structs[s.0 as usize].fields.iter().any(|f| self.is_rc(f.ty)),
                    _ => false,
                };
                if holds && !self.rc[i] {
                    self.rc[i] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn compute_reach(&mut self, comps: &[Vec<TypeId>]) {
        for (i, reach) in self.reach.iter_mut().enumerate() {
            let mut seen = BitSet::default();
            let mut todo = vec![i];
            while let Some(t) = todo.pop() {
                if seen.insert(t) {
                    todo.extend(comps[t].iter().map(|c| c.0 as usize));
                }
            }
            *reach = seen;
        }
        let special: Vec<bool> = self
            .p
            .types
            .iter()
            .map(|(_, t)| match t {
                Type::Class(c) => self.weak[c.0 as usize] || self.p.classes[c.0 as usize].del.is_some(),
                _ => false,
            })
            .collect();
        for i in 0..comps.len() {
            self.observable[i] = self.reach[i].iter().any(|t| special[t]);
        }
    }

    fn compute_holders(&mut self) {
        // Inline values cannot be recursive, so this ends.
        fn visit(t: &Types, part: TypeId, whole: usize, out: &mut [BitSet]) {
            if t.is_value_struct(part) && out[part.0 as usize].insert(whole) {
                t.members(part).iter().for_each(|m| visit(t, m.1, whole, out));
            }
        }
        let mut out = std::mem::take(&mut self.holders);
        for i in 0..out.len() {
            visit(self, TypeId(i as u32), i, &mut out);
        }
        self.holders = out;
    }

    fn compute_used(&mut self, comps: &[Vec<TypeId>]) {
        let p = self.p;
        let mut todo: Vec<TypeId> = vec![];
        for f in &p.funcs {
            todo.push(f.ret);
            for l in &f.locals {
                todo.push(l.ty);
                if l.boxed {
                    self.boxes.insert(l.ty.0 as usize);
                }
            }
            walk::each_expr(Node::Block(&f.body), &mut |e| todo.push(e.ty));
        }
        todo.extend(p.globals.iter().map(|g| g.ty));
        let fields = p.classes.iter().flat_map(|c| &c.fields).chain(p.structs.iter().flat_map(|s| &s.fields));
        todo.extend(fields.chain(p.enums.iter().flat_map(|e| e.variants.iter().flat_map(|v| &v.fields))).map(|f| f.ty));
        for x in &p.externs {
            todo.extend(&x.params);
            todo.push(x.ret);
        }
        for s in &p.slots {
            todo.extend(&s.params);
            todo.push(s.ret);
        }
        while let Some(t) = todo.pop() {
            if self.used.insert(t.0 as usize) {
                todo.extend(&comps[t.0 as usize]);
                if let Type::Func { params, ret } = self.get(t) {
                    todo.extend(params);
                    todo.push(*ret);
                }
            }
        }
    }

    // ------------------------------------------------------------- C names

    /// The value is a pointer to a counted object.
    pub fn is_ptr(&self, t: TypeId) -> bool {
        match self.get(t) {
            Type::Str
            | Type::List(_)
            | Type::Dict(..)
            | Type::Set(_)
            | Type::Func { .. }
            | Type::Class(_)
            | Type::Weak(_)
            | Type::JsVal => true,
            Type::Enum(e) => !self.p.enums[e.0 as usize].is_plain(),
            Type::Optional(e) => self.is_ptr(*e),
            _ => false,
        }
    }

    pub fn c(&self, t: TypeId) -> String {
        match self.get(t) {
            Type::Unit => "void".into(),
            Type::Bool => "bool".into(),
            Type::Int(k) => c_int(*k).into(),
            Type::Float(FloatKind::F64) => "double".into(),
            Type::Float(FloatKind::F32) => "float".into(),
            Type::Str => "wr_str *".into(),
            Type::List(_) => format!("L{} *", t.0),
            Type::Dict(..) => format!("D{} *", t.0),
            Type::Set(_) => format!("H{} *", t.0),
            Type::Tuple(_) => format!("T{}", t.0),
            Type::Optional(e) if self.is_ptr(*e) => self.c(*e),
            Type::Optional(_) => format!("O{}", t.0),
            Type::Func { .. } => "wr_closure *".into(),
            Type::Class(_) => "wr_obj *".into(),
            Type::Struct(s) => format!("S_{}", self.p.structs[s.0 as usize].symbol),
            Type::Enum(e) if self.p.enums[e.0 as usize].is_plain() => "int32_t".into(),
            Type::Enum(_) => "wr_enum *".into(),
            Type::Weak(_) => "wr_weak *".into(),
            Type::Ptr => "void *".into(),
            Type::JsVal => "wr_jsval *".into(),
        }
    }

    /// Declaration of a variable, with the usual spacing.
    pub fn decl(&self, t: TypeId, name: &str) -> String {
        let c = self.c(t);
        if c.ends_with('*') { format!("{c}{name}") } else { format!("{c} {name}") }
    }

    pub fn zero(&self, t: TypeId) -> String {
        match self.get(t) {
            Type::Unit => String::new(),
            Type::Bool => "false".into(),
            Type::Tuple(_) | Type::Struct(_) => format!("({}){{0}}", self.c(t)),
            Type::Optional(e) if !self.is_ptr(*e) => format!("({}){{0}}", self.c(t)),
            Type::Int(_) | Type::Float(_) => "0".into(),
            Type::Enum(e) if self.p.enums[e.0 as usize].is_plain() => "0".into(),
            _ => "NULL".into(),
        }
    }

    /// Common part of the names of the counting functions and whether the retain function is shared
    /// between types.
    fn rc_names(&self, t: TypeId) -> (String, String) {
        let same = |s: &str| (s.to_string(), s.to_string());
        match self.get(t) {
            Type::Str => same("wr_str"),
            Type::List(_) => same(&format!("L{}", t.0)),
            Type::Dict(..) => same(&format!("D{}", t.0)),
            Type::Set(_) => same(&format!("H{}", t.0)),
            Type::Func { .. } => same("wr_closure"),
            Type::Weak(_) => same("wr_weak"),
            Type::JsVal => same("wr_jsval"),
            Type::Class(c) => ("wr_obj".into(), format!("C_{}", self.p.classes[c.0 as usize].symbol)),
            Type::Enum(e) => ("wr_enum".into(), format!("E_{}", self.p.enums[e.0 as usize].symbol)),
            Type::Optional(e) if self.is_ptr(*e) => self.rc_names(*e),
            _ => same(&self.c(t)),
        }
    }

    /// Name of the function that adds a reference and returns its argument.
    pub fn retain(&self, t: TypeId) -> String {
        if !self.is_rc(t) {
            return "wr_ret_none".into();
        }
        let optional = matches!(self.get(t), Type::Optional(e) if self.is_ptr(*e));
        format!("{}_{}", self.rc_names(t).0, if optional { "oretain" } else { "retain" })
    }

    /// Name of the function that gives up a reference.
    pub fn release(&self, t: TypeId) -> String {
        if !self.is_rc(t) {
            return "wr_rel_none".into();
        }
        format!("{}_release", self.rc_names(t).1)
    }

    pub fn payload(&self, t: TypeId) -> TypeId {
        match self.get(t) {
            Type::Optional(e) => *e,
            _ => t,
        }
    }

    // ------------------------------------------------------------ hashing

    /// Names of hash function, equality function and "key not found" panic for a key type.
    pub fn key_fns(&self, k: TypeId) -> (String, String, String) {
        let s = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
        match self.get(k) {
            Type::Int(IntKind::U64) => s("wr_hash_key_int", "wr_key_eq", "wr_badkey_u64"),
            Type::Int(_) => s("wr_hash_key_int", "wr_key_eq", "wr_badkey_i64"),
            Type::Bool => s("wr_hash_key_int", "wr_key_eq", "wr_badkey_bool"),
            Type::Float(FloatKind::F64) => s("wr_hash_key_f64", "wr_key_eq_float", "wr_badkey_f64"),
            Type::Float(FloatKind::F32) => s("wr_hash_key_f64", "wr_key_eq_float", "wr_badkey_f32"),
            Type::Str => s("wr_hash_key_str", "wr_key_same", "wr_badkey_str"),
            _ => (format!("K{}_hash", k.0), format!("K{}_eq", k.0), "wr_badkey_other".into()),
        }
    }

    pub fn has_builtin_key(&self, k: TypeId) -> bool {
        matches!(self.get(k), Type::Int(_) | Type::Bool | Type::Float(_) | Type::Str)
    }

    // -------------------------------------------------------- type section

    fn used_types(&self) -> impl Iterator<Item = (TypeId, &'p Type)> + '_ {
        self.p.types.iter().filter(|(id, _)| self.used.contains(id.0 as usize))
    }

    /// `O5` for optionals that are structs.
    fn is_value_struct(&self, t: TypeId) -> bool {
        match self.get(t) {
            Type::Tuple(_) | Type::Struct(_) => true,
            Type::Optional(e) => !self.is_ptr(*e),
            _ => false,
        }
    }

    /// Structs by value must be defined before they are used as members.
    fn value_structs(&self) -> Vec<TypeId> {
        fn visit(t: &Types, id: TypeId, done: &mut BitSet, out: &mut Vec<TypeId>) {
            if !t.is_value_struct(id) || !done.insert(id.0 as usize) {
                return;
            }
            match t.get(id) {
                Type::Tuple(ts) => ts.iter().for_each(|x| visit(t, *x, done, out)),
                Type::Optional(e) => visit(t, *e, done, out),
                Type::Struct(s) => t.p.structs[s.0 as usize].fields.iter().for_each(|f| visit(t, f.ty, done, out)),
                _ => {}
            }
            out.push(id);
        }
        let (mut done, mut out) = (BitSet::default(), vec![]);
        for (id, _) in self.used_types() {
            visit(self, id, &mut done, &mut out);
        }
        out
    }

    /// Members of a struct by value: name and type.
    fn members(&self, t: TypeId) -> Vec<(String, TypeId)> {
        match self.get(t) {
            Type::Tuple(ts) => ts.iter().enumerate().map(|(i, t)| (format!("e{i}"), *t)).collect(),
            Type::Optional(e) => vec![("val".into(), *e)],
            Type::Struct(s) => named(&self.p.structs[s.0 as usize].fields, 0),
            _ => vec![],
        }
    }

    /// C condition: two values of the same type have the same bits, padding aside.
    pub fn same_bits(&self, t: TypeId, a: &str, b: &str) -> String {
        fn visit(types: &Types, t: TypeId, path: &str, out: &mut Vec<(String, bool)>) {
            match types.get(t) {
                Type::Unit => {}
                Type::Tuple(_) | Type::Struct(_) | Type::Optional(_) if !types.is_ptr(t) => {
                    if matches!(types.get(t), Type::Optional(_)) {
                        out.push((format!("{path}.has"), false));
                    }
                    for (name, ty) in types.members(t) {
                        visit(types, ty, &format!("{path}.{name}"), out);
                    }
                }
                other => out.push((path.into(), matches!(other, Type::Float(_)))),
            }
        }
        let mut parts = vec![];
        visit(self, t, "", &mut parts);
        let tests: Vec<String> = parts
            .iter()
            .map(|(p, float)| {
                if *float { format!("!memcmp(&{a}{p}, &{b}{p}, sizeof {a}{p})") } else { format!("{a}{p} == {b}{p}") }
            })
            .collect();
        if tests.is_empty() { "true".into() } else { tests.join(" && ") }
    }

    /// Struct definitions of every type.
    pub fn emit_structs(&self, out: &mut String) {
        let p = self.p;
        for (id, t) in self.used_types() {
            let n = id.0;
            let _ = match t {
                Type::List(_) => writeln!(out, "typedef struct L{n} L{n};"),
                Type::Dict(..) => writeln!(out, "typedef struct D{n} D{n};"),
                Type::Set(_) => writeln!(out, "typedef struct H{n} H{n};"),
                _ => Ok(()),
            };
        }
        for id in self.value_structs() {
            let mut body = String::new();
            if matches!(self.get(id), Type::Optional(_)) {
                body.push_str(" bool has;");
            }
            for (name, ty) in self.members(id) {
                let _ = write!(body, " {};", self.decl(ty, &name));
            }
            if body.is_empty() {
                body.push_str(" char unused;"); // ISO C has no empty structs
            }
            let _ = writeln!(out, "typedef struct {{{body} }} {};", self.c(id));
        }
        for (id, t) in self.used_types() {
            let n = id.0;
            let _ = match t {
                Type::List(e) => writeln!(out, "WR_LIST_STRUCT(L{n}, {})", self.c(*e)),
                Type::Dict(k, v) => writeln!(
                    out,
                    "typedef struct {{ uint32_t hash; {}; {}; }} D{n}e;\nWR_TABLE_STRUCT(D{n}, D{n}e)",
                    self.decl(*k, "key"),
                    self.decl(*v, "val")
                ),
                Type::Set(k) => writeln!(
                    out,
                    "typedef struct {{ uint32_t hash; {}; }} H{n}e;\nWR_TABLE_STRUCT(H{n}, H{n}e)",
                    self.decl(*k, "key")
                ),
                Type::Func { params, ret } => {
                    let params: String = params.iter().map(|p| format!(", {}", self.c(*p))).collect();
                    writeln!(out, "typedef {} (*F{n})(wr_closure *{params});", self.c(*ret))
                }
                _ => Ok(()),
            };
        }
        for id in self.boxes.iter() {
            let _ = writeln!(out, "typedef struct {{ uint32_t rc; {}; }} B{id};", self.decl(TypeId(id as u32), "val"));
        }
        for c in self.classes_by_cid() {
            let class = &p.classes[c.0 as usize];
            let head = match class.base {
                Some(b) => format!("struct C_{} base;", p.classes[b.0 as usize].symbol),
                None if self.weak[c.0 as usize] => "wr_wobj h;".into(),
                None => "wr_obj h;".into(),
            };
            let _ = write!(out, "struct C_{} {{ {head}", class.symbol);
            let own = self.own_fields(c);
            for (name, ty) in named(&class.fields[own..], own) {
                let _ = write!(out, " {};", self.decl(ty, &name));
            }
            if class.del.is_some() && class.base.is_none_or(|b| p.classes[b.0 as usize].del.is_none()) {
                out.push_str(" bool made;");
            }
            let _ = writeln!(out, " }}; /* {} */", comment(&class.name));
        }
        for e in p.enums.iter().filter(|e| !e.is_plain()) {
            for (i, v) in e.variants.iter().enumerate().filter(|(_, v)| !v.fields.is_empty()) {
                let _ = write!(out, "typedef struct {{ wr_enum h;");
                for (name, ty) in named(&v.fields, 0) {
                    let _ = write!(out, " {};", self.decl(ty, &name));
                }
                let _ = writeln!(out, " }} E_{}_{i}; /* {}.{} */", e.symbol, comment(&e.name), comment(&v.name));
            }
        }
        for f in p.funcs.iter().filter(|f| f.is_closure) {
            let _ = write!(out, "typedef struct {{ wr_closure h;");
            for (i, &c) in f.captures.iter().enumerate() {
                let _ = write!(out, " {};", self.capture_decl(f, c, &format!("c{i}")));
            }
            let _ = writeln!(out, " }} V_{};", f.symbol);
        }
    }

    /// Declaration of a captured variable: the shared box, or a copy.
    pub fn capture_decl(&self, f: &Func, c: LocalId, name: &str) -> String {
        let l = &f.locals[c.0 as usize];
        if l.boxed { format!("B{} *{name}", l.ty.0) } else { self.decl(l.ty, name) }
    }

    fn deep(&self, elems: &[TypeId], own: TypeId) -> u8 {
        elems.iter().any(|e| self.reach[e.0 as usize].contains(own.0 as usize)) as u8
    }

    /// Everything that operates on the types. Comes after the prototypes of the program's functions,
    /// because user-defined hashing and `__del__` are called from here. `user_keys`: key types whose hashing or
    /// comparison can have effects.
    pub fn emit_functions(&self, out: &mut String, func_name: &dyn Fn(FuncId) -> String, user_keys: &BitSet) {
        let p = self.p;
        // Counting first: containers and value types can contain each other in any order.
        for (id, t) in self.used_types() {
            let n = id.0;
            let _ = match t {
                Type::List(_) => writeln!(out, "WR_RC_FNS(L{n})"),
                Type::Dict(..) => writeln!(out, "WR_RC_FNS(D{n})"),
                Type::Set(_) => writeln!(out, "WR_RC_FNS(H{n})"),
                _ => Ok(()),
            };
        }
        for c in &p.classes {
            let _ = writeln!(out, "static WR_HOT_NOINLINE void C_{}_drop(void *p);", c.symbol);
        }
        if !p.classes.is_empty() {
            let drops: Vec<String> =
                self.classes_by_cid().iter().map(|c| format!("C_{}_drop", p.classes[c.0 as usize].symbol)).collect();
            let _ = writeln!(
                out,
                "static void (*const wr_class_drops[])(void *) = {{ {} }};\n\
                 WR_INLINE void wr_drop_object(wr_obj *o) {{ wr_class_drops[o->cid](o); }}",
                drops.join(", ")
            );
        }
        for i in 0..p.classes.len() {
            let _ = writeln!(out, "{}", self.class_release(ClassId(i as u32)));
        }
        for e in p.enums.iter().filter(|e| !e.is_plain()) {
            let s = &e.symbol;
            let _ = writeln!(out, "static WR_HOT_NOINLINE void E_{s}_drop(void *p);");
            let _ = writeln!(
                out,
                "WR_INLINE void E_{s}_release(wr_enum *e) {{ if (e && !(e->rc & WR_IMMORTAL) && --e->rc == 0) E_{s}_drop(e); }}"
            );
        }
        for id in self.value_structs() {
            self.emit_value_fns(out, id);
        }
        for (id, t) in self.used_types() {
            self.emit_container(out, id, t, func_name, user_keys);
        }
        for id in self.boxes.iter() {
            let ty = TypeId(id as u32);
            let _ = writeln!(
                out,
                "static B{id} *B{id}_new({}) {{ B{id} *b = (B{id} *)wr_alloc(sizeof(B{id})); b->rc = 1; b->val = v; return b; }}\n\
                 WR_INLINE B{id} *B{id}_retain(B{id} *b) {{ b->rc++; return b; }}\n\
                 WR_INLINE void B{id}_release(B{id} *b) {{ if (b && --b->rc == 0) {{ {}(b->val); wr_free(b, sizeof(B{id})); }} }}",
                self.decl(ty, "v"),
                self.release(ty)
            );
        }
        for i in 0..p.classes.len() {
            self.emit_class(out, ClassId(i as u32), func_name);
        }
        for i in 0..p.enums.len() {
            self.emit_enum(out, EnumId(i as u32));
        }
        for f in p.funcs.iter().filter(|f| f.is_closure) {
            self.emit_closure(out, f, func_name);
        }
    }

    /// Objects of a class without subclasses are dropped directly, others through a table.
    fn class_release(&self, c: ClassId) -> String {
        let i = c.0 as usize;
        let s = &self.p.classes[i].symbol;
        let drop = if self.cid[i] == self.last[i] { format!("C_{s}_drop(o)") } else { "wr_drop_object(o)".into() };
        format!("WR_INLINE void C_{s}_release(wr_obj *o) {{ if (o && --o->rc == 0) {drop}; }}")
    }

    fn emit_value_fns(&self, out: &mut String, id: TypeId) {
        let c = self.c(id);
        if self.is_rc(id) {
            let _ = write!(out, "WR_INLINE {c} {c}_retain({c} v) {{");
            for (name, ty) in self.members(id).iter().filter(|m| self.is_rc(m.1)) {
                // The payload of `none` is all zero, therefore the variant that accepts NULL.
                let _ = if matches!(self.get(id), Type::Optional(_)) {
                    write!(out, " if (v.has) (void){}(v.{name});", self.retain(*ty))
                } else {
                    write!(out, " (void){}(v.{name});", self.retain(*ty))
                };
            }
            let _ = write!(out, " return v; }}\nWR_INLINE void {c}_release({c} v) {{");
            for (name, ty) in self.members(id).iter().filter(|m| self.is_rc(m.1)) {
                let _ = write!(out, " {}(v.{name});", self.release(*ty));
            }
            out.push_str(" }\n");
        }
        if let Type::Optional(e) = self.get(id) {
            let _ = writeln!(
                out,
                "WR_INLINE {} {c}_need({c} v, wr_loc loc) {{ if (WR_UNLIKELY(!v.has)) wr_panic(\"value is none\", loc); return v.val; }}",
                self.c(*e)
            );
        }
    }

    fn emit_container(
        &self,
        out: &mut String,
        id: TypeId,
        t: &Type,
        func_name: &dyn Fn(FuncId) -> String,
        user_keys: &BitSet,
    ) {
        let n = id.0;
        match t {
            Type::List(e) => {
                let _ = writeln!(
                    out,
                    "WR_LIST_FNS(L{n}, {}, {}, {}, {}, {})",
                    self.c(*e),
                    self.is_rc(*e) as u8,
                    self.retain(*e),
                    self.release(*e),
                    self.deep(&[*e], id)
                );
                if *self.get(*e) == Type::Str {
                    let _ = writeln!(out, "WR_LIST_STR_FNS(L{n})");
                }
                if *self.get(*e) == Type::Int(IntKind::U8) {
                    let _ = writeln!(out, "WR_LIST_BYTE_FNS(L{n})");
                }
            }
            Type::Dict(k, v) => {
                self.emit_key(out, *k, func_name);
                self.emit_table(out, &format!("D{n}"), id, &[("key", *k), ("val", *v)], user_keys);
                let (hash, _, bad) = self.key_fns(*k);
                let _ = writeln!(
                    out,
                    "WR_DICT_FNS(D{n}, D{n}e, {}, {}, {hash}, {}, {}, {}, {bad}, {})",
                    self.c(*k),
                    self.c(*v),
                    self.retain(*k),
                    self.is_rc(*v) as u8,
                    self.release(*v),
                    user_keys.contains(k.0 as usize) as u8
                );
                // dict.get: `none` is a NULL pointer or a struct.
                if let Some(opt) = self.p.types.find(&Type::Optional(*v)) {
                    if self.used.contains(opt.0 as usize) {
                        let found = if self.is_ptr(opt) { "*p".into() } else { format!("({}){{true, *p}}", self.c(opt)) };
                        let _ = writeln!(
                            out,
                            "WR_INLINE {} {{ {} *p = D{n}_ptr(d, k); return p ? {found} : {}; }}",
                            self.decl(opt, &format!("D{n}_get(D{n} *d, {})", self.decl(*k, "k"))),
                            self.c(*v),
                            self.zero(opt)
                        );
                    }
                }
            }
            Type::Set(k) => {
                self.emit_key(out, *k, func_name);
                self.emit_table(out, &format!("H{n}"), id, &[("key", *k)], user_keys);
                let hash = self.key_fns(*k).0;
                let user = user_keys.contains(k.0 as usize) as u8;
                let _ = writeln!(out, "WR_SET_FNS(H{n}, H{n}e, {}, {hash}, {}, {user})", self.c(*k), self.retain(*k));
            }
            _ => {}
        }
    }

    fn emit_table(&self, out: &mut String, d: &str, id: TypeId, parts: &[(&str, TypeId)], user_keys: &BitSet) {
        let rc = parts.iter().any(|p| self.is_rc(p.1));
        if rc {
            let _ = write!(out, "WR_INLINE void {d}_eret({d}e *e) {{");
            for (name, ty) in parts.iter().filter(|p| self.is_rc(p.1)) {
                let _ = write!(out, " (void){}(e->{name});", self.retain(*ty));
            }
            let _ = write!(out, " }}\nWR_INLINE void {d}_erel({d}e *e) {{");
            for (name, ty) in parts.iter().filter(|p| self.is_rc(p.1)) {
                let _ = write!(out, " {}(e->{name});", self.release(*ty));
            }
            out.push_str(" }\n");
        }
        let key = parts[0].1;
        let (hash, eq, _) = self.key_fns(key);
        let types: Vec<TypeId> = parts.iter().map(|p| p.1).collect();
        let (eret, erel) =
            if rc { (format!("{d}_eret"), format!("{d}_erel")) } else { ("(void)".into(), "(void)".into()) };
        let _ = writeln!(
            out,
            "WR_TABLE_FNS({d}, {d}e, {}, {hash}, {eq}, {}, {}, {}, {eret}, {erel}, {}, {})",
            self.c(key),
            self.retain(key),
            self.release(key),
            rc as u8,
            self.deep(&types, id),
            user_keys.contains(key.0 as usize) as u8
        );
    }

    /// Hashing of tuples, structs, enums and classes goes through functions of the program.
    fn emit_key(&self, out: &mut String, k: TypeId, func_name: &dyn Fn(FuncId) -> String) {
        if self.has_builtin_key(k) {
            return;
        }
        let Some(ops) = self.p.key_ops.get(&k) else {
            let _ = writeln!(out, "#error \"no hash function for a key type\"");
            return;
        };
        let n = k.0;
        let guard = format!("WR_KEY_{n}");
        let _ = writeln!(
            out,
            "#ifndef {guard}\n#define {guard}\n\
             WR_INLINE uint32_t K{n}_hash({}) {{ return wr_mix((uint64_t){}(k)); }}\n\
             WR_INLINE bool K{n}_eq({}, {}) {{ return {}(a, b); }}\n#endif",
            self.decl(k, "k"),
            func_name(ops.hash),
            self.decl(k, "a"),
            self.decl(k, "b"),
            func_name(ops.eq)
        );
    }

    fn emit_class(&self, out: &mut String, c: ClassId, func_name: &dyn Fn(FuncId) -> String) {
        let class = &self.p.classes[c.0 as usize];
        let s = &class.symbol;
        let cid = self.cid[c.0 as usize];
        let field = |i: usize| {
            let owner = self.field_owner(c, i);
            let f = &class.fields[i];
            format!("((struct C_{} *)o)->{}", self.p.classes[owner.0 as usize].symbol, field_name(i, &f.name))
        };
        // Constructor: references start as NULL, everything else is assigned before it is read.
        let _ = write!(
            out,
            "WR_INLINE wr_obj *C_{s}_new(void) {{ wr_obj *o = (wr_obj *)wr_alloc(sizeof(struct C_{s})); o->rc = 1; o->cid = {cid}u;"
        );
        if self.weak[c.0 as usize] {
            out.push_str(" ((wr_wobj *)o)->weak = NULL;");
        }
        let made = self.made(c, "o");
        if let Some(made) = &made {
            let _ = write!(out, " {made} = true;");
        }
        out.push_str(" return o; }\n");
        // Destructor.
        let own_type = self.p.types.find(&Type::Class(c));
        let deep = (0..class.fields.len()).any(|i| {
            let reach = &self.reach[class.fields[i].ty.0 as usize];
            own_type.is_some_and(|t| reach.contains(t.0 as usize)) || self.reaches_base(reach, c)
        });
        let deep = deep as u8;
        let _ = writeln!(out, "static WR_HOT_NOINLINE void C_{s}_drop(void *p) {{\n  wr_obj *o = (wr_obj *)p;");
        // First of all: nobody may find the object while its release is put off.
        if self.weak[c.0 as usize] {
            out.push_str("  wr_weak_clear(o);\n");
        }
        let _ = writeln!(out, "  WR_DROP_ENTER({deep}, p, C_{s}_drop)");
        if let (Some(del), Some(made)) = (class.del, made) {
            let _ = writeln!(out, "  if ({made}) {{");
            // The object is alive again while __del__ runs, and stays so if it stored `self`.
            let raises = self.p.funcs[del.0 as usize].raises;
            out.push_str("  o->rc = 1;\n");
            // It can run while an error is on its way, which its own calls must not mistake for theirs.
            out.push_str("  wr_obj *saved = wr_err; wr_err = NULL;\n");
            let _ = writeln!(out, "  {}(o);", func_name(del));
            if raises {
                out.push_str("  if (wr_err) wr_uncaught();\n");
            }
            out.push_str("  wr_err = saved;\n");
            let _ = writeln!(out, "  if (--o->rc != 0) {{ WR_DROP_LEAVE({deep}) return; }}");
            if self.weak[c.0 as usize] {
                out.push_str("  wr_weak_clear(o);\n");
            }
            out.push_str("  }\n");
        }
        for (i, f) in class.fields.iter().enumerate().filter(|(_, f)| self.is_rc(f.ty)) {
            let _ = writeln!(out, "  {}({});", self.release(f.ty), field(i));
        }
        let _ = writeln!(out, "  wr_free(o, sizeof(struct C_{s}));\n  WR_DROP_LEAVE({deep})\n}}");
    }

    /// A field of type `Base` can hold an object of class `c`.
    fn reaches_base(&self, reach: &BitSet, c: ClassId) -> bool {
        reach.iter().any(|t| matches!(self.get(TypeId(t as u32)), Type::Class(b) if self.is_subclass(c, *b)))
    }

    fn emit_enum(&self, out: &mut String, id: EnumId) {
        let e = &self.p.enums[id.0 as usize];
        if e.is_plain() {
            return;
        }
        let s = &e.symbol;
        for (i, v) in e.variants.iter().enumerate() {
            if v.fields.is_empty() {
                let _ = writeln!(out, "static wr_enum E_{s}_v{i} = {{ WR_IMMORTAL, {i} }};");
                continue;
            }
            let fields = named(&v.fields, 0);
            let params: Vec<String> = fields.iter().map(|(n, t)| self.decl(*t, n)).collect();
            let _ = write!(
                out,
                "WR_INLINE wr_enum *E_{s}_new{i}({}) {{ E_{s}_{i} *e = (E_{s}_{i} *)wr_alloc(sizeof(E_{s}_{i})); e->h.rc = 1; e->h.tag = {i};",
                params.join(", ")
            );
            for (n, _) in &fields {
                let _ = write!(out, " e->{n} = {n};");
            }
            out.push_str(" return &e->h; }\n");
        }
        let own = self.p.types.find(&Type::Enum(id));
        let deep = e.variants.iter().flat_map(|v| &v.fields).any(|f| {
            own.is_some_and(|t| self.reach[f.ty.0 as usize].contains(t.0 as usize))
        }) as u8;
        let _ = writeln!(
            out,
            "static WR_HOT_NOINLINE void E_{s}_drop(void *p) {{\n  WR_DROP_ENTER({deep}, p, E_{s}_drop)\n  switch (((wr_enum *)p)->tag) {{"
        );
        for (i, v) in e.variants.iter().enumerate().filter(|(_, v)| !v.fields.is_empty()) {
            let _ = write!(out, "  case {i}: {{ E_{s}_{i} *e = (E_{s}_{i} *)p;");
            for (n, t) in named(&v.fields, 0).iter().filter(|m| self.is_rc(m.1)) {
                let _ = write!(out, " {}(e->{n});", self.release(*t));
            }
            let _ = writeln!(out, " wr_free(e, sizeof *e); break; }}");
        }
        let _ = writeln!(out, "  }}\n  WR_DROP_LEAVE({deep})\n}}");
    }

    fn emit_closure(&self, out: &mut String, f: &Func, func_name: &dyn Fn(FuncId) -> String) {
        let s = &f.symbol;
        let id = FuncId(self.p.funcs.iter().position(|g| std::ptr::eq(f, g)).unwrap() as u32);
        let captured = |c: &LocalId| {
            let l = &f.locals[c.0 as usize];
            if l.boxed { Some(format!("B{}_release", l.ty.0)) } else { self.is_rc(l.ty).then(|| self.release(l.ty)) }
        };
        // A function that wraps a function that wraps a function ...
        let deep = f.captures.iter().any(|c| {
            let reach = &self.reach[f.locals[c.0 as usize].ty.0 as usize];
            reach.iter().any(|t| matches!(self.get(TypeId(t as u32)), Type::Func { .. }))
        }) as u8;
        let _ = write!(out, "static void V_{s}_drop(void *p) {{ V_{s} *v = (V_{s} *)p; WR_DROP_ENTER({deep}, p, V_{s}_drop)");
        for (i, c) in f.captures.iter().enumerate() {
            if let Some(release) = captured(c) {
                let _ = write!(out, " {release}(v->c{i});");
            }
        }
        let _ = writeln!(out, " wr_free(v, sizeof *v); WR_DROP_LEAVE({deep}) }}");
        let params: Vec<String> =
            f.captures.iter().enumerate().map(|(i, c)| self.capture_decl(f, *c, &format!("c{i}"))).collect();
        let _ = write!(
            out,
            "static wr_closure *V_{s}_new({}) {{ V_{s} *v = (V_{s} *)wr_alloc(sizeof *v); v->h.rc = 1; \
             v->h.fn = (void (*)(void)){}; v->h.drop = V_{s}_drop;",
            if params.is_empty() { "void".into() } else { params.join(", ") },
            func_name(id)
        );
        for i in 0..f.captures.len() {
            let _ = write!(out, " v->c{i} = c{i};");
        }
        out.push_str(" return &v->h; }\n");
    }
}

fn named(fields: &[Field], first: usize) -> Vec<(String, TypeId)> {
    fields.iter().enumerate().map(|(i, f)| (field_name(first + i, &f.name), f.ty)).collect()
}

/// Names end up in comments, which they must not close.
fn comment(s: &str) -> String {
    s.replace("*/", "* /")
}

/// Class names by class number, for messages and `type(x)`.
pub fn class_names(t: &Types) -> BTreeMap<u32, String> {
    t.p.classes.iter().enumerate().map(|(i, c)| (t.cid[i], c.name.clone())).collect()
}
