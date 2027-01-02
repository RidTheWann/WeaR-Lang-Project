//! Type expressions, conversions between types, common types, and the type-directed operations
//! (`==`, `<`, hashing, conversion to text) a type must support.

use super::*;
use crate::decls::FnOwner;
use wear_ir::Builtin;
use super::exprs::{block, is_none, unwrap};
use wear_ir::{FloatKind, IntKind};
use wear_syntax::ast::{Ident, TypeExpr, TypeExprKind};

/// Operations that every use of a type may need.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Op {
    Eq,
    Lt,
    Hash,
    Str,
    Repr,
    /// `__del__` of a class; not an operation, but found the same way.
    Del,
}

/// Where a value goes, for error messages.
#[derive(Clone)]
pub enum Why {
    Value,
    Arg { func: Name, param: Name },
    Assign(Name),
    Return(Name),
    Field(Name),
    /// A new value for `xs[i]`.
    Element,
    /// An element of a literal or a comprehension.
    Part,
    /// An element of a comprehension over values of different types.
    Mixed,
    Index,
    /// The key of `d[k] = v`.
    Key,
    /// The third argument of `range`.
    Step,
}

/// `-> none`
fn is_nothing(te: &TypeExpr) -> bool {
    matches!(&te.kind, TypeExprKind::Name { path, args } if path.len() == 1 && args.is_empty() && matches!(&*path[0].name, "none" | "void" | "None" | "kosong"))
}

impl<'a> Checker<'a> {
    // -------------------------------------------------- resolving variables

    /// Fixes the type of an int literal.
    fn default_lit(&mut self, v: u32) {
        let float = self.t.vars[v as usize].origins.iter().any(|o| match o.owner {
            Owner::Program => self.global_promos.contains(&o.span),
            Owner::Inst(i) => {
                self.ctxs.iter().rev().find(|c| c.inst.0 == i).is_some_and(|c| c.promos.lits.contains(&o.span))
            }
        });
        self.t.bind(v, if float { FLOAT } else { INT });
    }

    /// Fixes all literal types this instance created.
    pub(super) fn default_literals(&mut self, id: InstId) {
        for v in self.cxr().first_var..self.t.vars.len() {
            let d = &self.t.vars[v];
            if d.bound.is_none() && d.origins.iter().any(|o| o.owner == Owner::Inst(id.0)) {
                self.default_lit(v as u32);
            }
        }
    }

    /// The type as far as it is known, with an undecided literal fixed. May still be a variable.
    pub fn concrete(&mut self, t: Ty) -> Ty {
        if self.t.is_plain(t) {
            return t;
        }
        if self.t.open_lit(t) {
            if let Some(v) = self.t.lit_var(t) {
                self.default_lit(v);
            }
        }
        let s = self.t.shallow(t);
        if self.t.open_var(s).is_some() && !self.pending.is_empty() {
            self.force_lambdas();
            return self.t.shallow(t);
        }
        s
    }

    pub fn kind(&mut self, t: Ty) -> TyK {
        let t = self.concrete(t);
        self.t.get(t)
    }

    /// Replaces all variables that are known, and fixes all literals inside.
    pub fn settle(&mut self, t: Ty) -> Ty {
        if self.t.is_plain(t) {
            return t;
        }
        let mut vars = vec![];
        self.t.free_vars(t, &mut vars);
        for v in vars {
            if !self.t.vars[v as usize].origins.is_empty() && self.t.vars[v as usize].bound.is_none() {
                self.default_lit(v);
            }
        }
        self.t.zonk(t)
    }

    /// Literals in the type of a global or field may be used by the whole program.
    pub fn share_literals(&mut self, t: Ty) {
        let mut vars = vec![];
        self.t.free_vars(t, &mut vars);
        for v in vars {
            let origins = self.t.vars[v as usize].origins.clone();
            if !origins.is_empty() && origins.iter().any(|o| o.owner != Owner::Program) {
                let shared = origins.into_iter().map(|o| Origin { owner: Owner::Program, ..o }).collect();
                self.t.set_origins(v, shared);
            }
        }
    }

    // ----------------------------------------------------- type expressions

    pub fn lower_type(&mut self, te: &TypeExpr) -> Ty {
        let env = &self.cxr().env;
        let (module, generics) = (env.module, env.generics.clone());
        self.lower_type_in(te, module, &generics)
    }

    /// The same for a type that stands in the program, such as that of a parameter, which every call looks up.
    pub fn written_type(&mut self, te: &'a TypeExpr, m: ModId, generics: &[(Name, Ty)]) -> Ty {
        if !generics.is_empty() {
            return self.lower_type_in(te, m, generics);
        }
        if let Some(t) = self.written.get(&std::ptr::from_ref(te)) {
            return *t;
        }
        let noted = |s: &Self| (s.needs.len(), s.t.vars.len(), s.ctxs.get(s.cur).map_or(&s.diags, |c| &c.diags).len());
        let before = noted(self);
        let t = self.lower_type_in(te, m, generics);
        // Nothing has to be said about it every time, and nothing will be found out about it.
        if self.t.is_plain(t) && !self.t.has_error(t) && noted(self) == before {
            self.written.insert(te, t);
        }
        t
    }

    /// The same for the type behind `->`.
    pub fn written_ret(&mut self, te: &'a TypeExpr, m: ModId, generics: &[(Name, Ty)]) -> Ty {
        if is_nothing(te) { UNIT } else { self.written_type(te, m, generics) }
    }

    /// Return types may also be `none`/`void`.
    pub fn lower_ret_in(&mut self, te: &TypeExpr, m: ModId, generics: &[(Name, Ty)]) -> Ty {
        self.lower_ret(te, m, generics, 0)
    }

    fn lower_ret(&mut self, te: &TypeExpr, m: ModId, generics: &[(Name, Ty)], depth: u32) -> Ty {
        if is_nothing(te) { UNIT } else { self.lower_te(te, m, generics, depth) }
    }

    pub fn lower_type_in(&mut self, te: &TypeExpr, m: ModId, generics: &[(Name, Ty)]) -> Ty {
        self.lower_te(te, m, generics, 0)
    }

    fn lower_te(&mut self, te: &TypeExpr, m: ModId, generics: &[(Name, Ty)], depth: u32) -> Ty {
        // Aliases can double the size of a type again and again.
        const MOST: u32 = 5000;
        self.lowered = if depth == 0 { (1, te.span) } else { (self.lowered.0 + 1, self.lowered.1) };
        if self.lowered.0 > MOST {
            return ERROR;
        }
        if depth > 40 || self.lowered.0 == MOST {
            self.err(self.lowered.1, "this type is nested too deeply or refers to itself", "tipe ini bersarang terlalu dalam atau merujuk dirinya sendiri");
            self.lowered.0 = MOST;
            return ERROR;
        }
        let d = depth + 1;
        match &te.kind {
            TypeExprKind::Optional(t) => {
                let t = self.lower_te(t, m, generics, d);
                self.t.optional(t)
            }
            TypeExprKind::Func { params, ret } => {
                let ps = params.iter().map(|p| self.lower_te(p, m, generics, d)).collect();
                let r = match ret {
                    Some(r) => self.lower_ret(r, m, generics, d),
                    None => UNIT,
                };
                self.t.func(ps, r)
            }
            TypeExprKind::Tuple(ts) => {
                let ts = ts.iter().map(|p| self.lower_te(p, m, generics, d)).collect();
                self.t.tuple(ts)
            }
            TypeExprKind::Weak(t) => {
                let mut c = self.lower_te(t, m, generics, d);
                if let &TyK::Optional(inner) = self.t.kind_ref(c) {
                    c = inner;
                }
                if !self.is_class(c) {
                    if !self.t.has_error(c) {
                        self.err(te.span, "`weak` needs a class", "`weak` (`lemah`) memerlukan sebuah kelas");
                    }
                    return ERROR;
                }
                self.t.mk(TyK::Weak(c))
            }
            TypeExprKind::Name { path, args } => self.lower_named(te, path, args, m, generics, d),
        }
    }

    pub fn is_class(&self, t: Ty) -> bool {
        matches!(self.t.kind_ref(t), TyK::Nom(d, _) if self.d.ty(*d).kind == TypeKind::Class)
    }

    fn lower_named(
        &mut self,
        te: &TypeExpr,
        path: &[Ident],
        args: &[TypeExpr],
        m: ModId,
        generics: &[(Name, Ty)],
        depth: u32,
    ) -> Ty {
        let name = &path[0].name;
        if path.len() == 1 && args.is_empty() {
            if let Some(g) = generics.iter().rev().find(|g| g.0 == *name) {
                return g.1;
            }
        }
        if &**name == "__Class" {
            let t = self.lower_te(&args[0], m, generics, depth);
            return self.class_value(t, m, te.span);
        }
        if &**name == "__Cell" && !self.loaded.mods[m.0 as usize].mixes {
            return STR;
        }
        if matches!(&**name, crate::typing::MIXED | "__Cell") {
            if let Some(json) = self.d.json[m.0 as usize] {
                return self.t.mk(TyK::Nom(json, Rc::from([])));
            }
            self.wants_mix.insert(m);
            self.err(te.span, "union types do not exist", "tipe gabungan tidak ada");
            return ERROR;
        }
        if let ("__Step", [t]) = (&**name, args) {
            let t = self.lower_te(t, m, generics, depth);
            return self.t.mk(TyK::Step(t));
        }
        let entry = self.d.lookup_path(m, path).map(|e| (e.ty, e.alias));
        let own = entry.is_some_and(|(ty, alias)| ty.is_some() || alias.is_some());
        if path.len() == 1 && !own {
            let simple = match &**name {
                "int" | "i64" | "bulat" => Some(INT),
                "float" | "f64" | "desimal" => Some(FLOAT),
                "f32" => Some(F32),
                "bool" | "logika" => Some(BOOL),
                "str" | "string" | "teks" => Some(STR),
                "i8" => Some(self.t.int(IntKind::I8)),
                "i16" => Some(self.t.int(IntKind::I16)),
                "i32" => Some(self.t.int(IntKind::I32)),
                "u8" | "byte" => Some(self.t.int(IntKind::U8)),
                "u16" => Some(self.t.int(IntKind::U16)),
                "u32" => Some(self.t.int(IntKind::U32)),
                "u64" => Some(self.t.int(IntKind::U64)),
                "ptr" => Some(PTR),
                "jsval" => Some(JSVAL),
                _ => None,
            };
            if let Some(t) = simple {
                if !args.is_empty() {
                    self.err(
                        te.span,
                        format!("`{name}` takes no type arguments"),
                        format!("`{name}` tidak punya argumen tipe"),
                    );
                }
                return t;
            }
            let arity = match &**name {
                "list" | "daftar" | "set" | "himpunan" => Some(1),
                "dict" | "kamus" => Some(2),
                "tuple" | "Tuple" if !args.is_empty() => Some(args.len()),
                "Optional" if args.len() == 1 => Some(1),
                _ => None,
            };
            if let Some(n) = arity {
                let mut ts: Vec<Ty> = args.iter().map(|a| self.lower_te(a, m, generics, depth)).collect();
                if ts.is_empty() {
                    ts = (0..n).map(|i| self.open(te.span, i as u32)).collect();
                } else if ts.len() != n {
                    self.err(
                        te.span,
                        format!("`{name}` takes {n} type argument{}, found {}", if n == 1 { "" } else { "s" }, ts.len()),
                        format!("`{name}` memerlukan {n} argumen tipe, ditemukan {}", ts.len()),
                    );
                    return ERROR;
                }
                return match &**name {
                    "list" | "daftar" => self.t.list(ts[0]),
                    "set" | "himpunan" => {
                        self.needs.push((Op::Hash, ts[0], te.span));
                        self.t.set(ts[0])
                    }
                    "dict" | "kamus" => {
                        self.needs.push((Op::Hash, ts[0], te.span));
                        let t = self.t.dict(ts[0], ts[1]);
                        self.with_default(t, te.span)
                    }
                    "Optional" => self.t.optional(ts[0]),
                    _ => self.t.tuple(ts),
                };
            }
        }
        if let Some((ty, alias)) = entry {
            // `Generator[int, None, None]` also names what is sent in and what is returned: nothing. It is
            // the only alias of the library with three parameters.
            let is_gen = alias.map(|a| &self.d.aliases[a.ix()]).is_some_and(|a| a.generics.len() == 3 && self.is_std_mod(a.module));
            let nothing = |a: &TypeExpr| matches!(&a.kind, TypeExprKind::Name { path, .. } if path.len() == 1 && &*path[0].name == "none");
            let mut lower = |a: &TypeExpr| match nothing(a) {
                true if is_gen => NONE_T,
                // `Awaitable[None]`, `Task[None]`
                true => self.nothing_type(),
                false => self.lower_te(a, m, generics, depth),
            };
            let mut ts: Vec<Ty> = args.iter().map(&mut lower).collect();
            if let Some(a) = alias {
                let al = &self.d.aliases[a.ix()];
                let (params, body, module) = (al.generics.clone(), al.ty, al.module);
                // `Generator[int]` is `Generator[int, None, None]`.
                if is_gen && ts.len() == 1 {
                    ts.resize(params.len(), NONE_T);
                }
                let Some(ts) = self.type_args(te, name, ts, params.len()) else { return ERROR };
                let env: Vec<(Name, Ty)> = params.into_iter().zip(ts).collect();
                let t = self.lower_te(body, module, &env, depth);
                return self.with_default(t, te.span);
            }
            if let Some(d) = ty {
                let n = self.d.ty(d).generics.len();
                let Some(ts) = self.type_args(te, name, ts, n) else { return ERROR };
                return self.t.mk(TyK::Nom(d, ts.into()));
            }
        }
        let shown = path.iter().map(|p| &*p.name).collect::<Vec<_>>().join(".");
        let mut d = match &*path[path.len() - 1].name {
            "Union" => Diag::error(te.span, "union types do not exist", "tipe gabungan tidak ada"),
            _ => Diag::error(te.span, format!("unknown type `{shown}`"), format!("tipe `{shown}` tidak dikenal")),
        };
        let mut names: Vec<Name> = self
            .d
            .visible_names(m)
            .into_iter()
            .filter(|n| self.d.lookup(m, n).is_some_and(|e| e.ty.is_some() || e.alias.is_some()))
            .collect();
        for b in ["int", "float", "str", "bool", "list", "dict", "set", "teks", "bulat", "desimal"] {
            names.push(b.into());
        }
        let help = match &*path[path.len() - 1].name {
            "Callable" => Some(("write the types of the parameters and of the result: `fn(int) -> str` or `Callable[[int], str]`", "tulis tipe parameter dan hasilnya: `fn(int) -> str` atau `Callable[[int], str]`")),
            "Any" | "object" => Some(("every value has one type here: leave the annotation out, or define an enum with one variant per type", "setiap nilai punya satu tipe di sini: hapus anotasinya, atau buat enum dengan satu varian per tipe")),
            "Union" => Some((
                "give the classes a common base class and write its name: `class Shape: pass`, `class Circle(Shape): ...`",
                "beri kelas-kelas itu kelas dasar bersama dan tulis namanya: `kelas Bentuk: lewati`, `kelas Lingkaran(Bentuk): ...`",
            )),
            _ => None,
        };
        if let Some((en, id)) = help {
            d = d.help(en, id);
        } else if let Some(b) = scan::best_match(&shown, names.iter().map(|n| &**n)) {
            d = d.help(format!("did you mean `{b}`?"), format!("maksud Anda `{b}`?"));
        }
        self.diag(d);
        ERROR
    }

    /// `type[Shape]`: a class that makes a `Shape`, which is a function. Subclasses are made with the
    /// arguments of the first class that takes some.
    fn class_value(&mut self, t: Ty, m: ModId, span: Span) -> Ty {
        let &TyK::Nom(d, _) = self.t.kind_ref(t) else { return self.open(span, 0) };
        if !self.is_class(t) {
            return self.open(span, 0);
        }
        // `KINDS["a"](5)` and `KINDS["a"]()`, or an argument with a name: a class as a value of any kind knows its default values.
        if self.any_functions && self.optional_args(d) {
            match self.d.json[m.0 as usize] {
                Some(_) => return self.json_type().unwrap_or(ERROR),
                None => {
                    self.wants_mix.insert(m);
                    self.mix_anyway = true;
                }
            }
        }
        let mut todo = vec![d];
        let mut params = vec![];
        while let Some(c) = (!todo.is_empty()).then(|| todo.remove(0)) {
            if let Some((_, fs)) = self.d.find_method(c, "__init__") {
                let decl = self.d.func(fs[0]);
                let (def, module): (&'a ast::FuncDef, _) = (decl.def, decl.module);
                let own = |s: &Self, p: &ast::Param| match &p.ty {
                    Some(TypeExpr { kind: TypeExprKind::Name { path, .. }, .. }) => s.d.ty(c).generics.iter().any(|g| *g == path[0].name),
                    _ => false,
                };
                for (i, p) in def.params.iter().skip(1).filter(|p| p.default.is_none() && !p.star).enumerate() {
                    params.push(match &p.ty {
                        Some(te) if !own(self, p) => self.lower_type_in(te, module, &[]),
                        _ => self.open(span, i as u32 + 1),
                    });
                }
            } else {
                for f in self.d.ty(c).fields.iter().filter(|f| f.default.is_none()).map(|f| f.ty).collect::<Vec<_>>() {
                    params.push(match f {
                        Some(te) if self.d.ty(c).generics.is_empty() => self.lower_type_in(te, self.d.ty(c).module, &[]),
                        _ => self.open(span, params.len() as u32 + 1),
                    });
                }
            }
            if !params.is_empty() {
                break;
            }
            todo.extend(&self.d.ty(c).children);
        }
        self.t.func(params, t)
    }

    /// The class or one below it can be made with different numbers of arguments.
    fn optional_args(&self, d: DeclId) -> bool {
        let init = self.d.find_method(d, "__init__").is_some_and(|(_, fs)| self.d.func(fs[0]).def.params.iter().any(|p| p.default.is_some() || p.star || p.rest));
        let t = self.d.ty(d);
        init || t.fields.iter().any(|f| f.default.is_some()) || t.children.iter().any(|c| self.optional_args(*c))
    }

    fn type_args(&mut self, te: &TypeExpr, name: &str, mut ts: Vec<Ty>, n: usize) -> Option<Vec<Ty>> {
        if ts.is_empty() {
            ts = (0..n).map(|i| self.open(te.span, i as u32)).collect();
        }
        if ts.len() != n {
            self.err(
                te.span,
                format!("`{name}` takes {n} type argument{}, found {}", if n == 1 { "" } else { "s" }, ts.len()),
                format!("`{name}` memerlukan {n} argumen tipe, ditemukan {}", ts.len()),
            );
            return None;
        }
        Some(ts)
    }

    // --------------------------------------------------------- conversions

    fn note_apart(&mut self, a: Ty, b: Ty) {
        let class = |s: &Self, t: Ty| {
            let t = match s.t.get(t) {
                TyK::Optional(t) => t,
                _ => t,
            };
            match s.t.get(t) {
                TyK::Nom(d, _) => Some(d),
                _ => None,
            }
        };
        if let (Some(a), Some(b)) = (class(self, a), class(self, b)) {
            if a != b && !self.apart.contains(&(a, b)) {
                self.apart.push((a, b));
            }
        }
    }

    pub(super) fn mismatch(&mut self, span: Span, from: Ty, to: Ty, why: &Why) {
        if self.t.has_error(from) || self.t.has_error(to) {
            return;
        }
        self.note_apart(from, to);
        self.note_odd_parts(from, to);
        self.same_kinds(from, to);
        if matches!(why, Why::Element) && *self.t.kind_ref(to) == TyK::Str && self.is_data(from) {
            self.want_cells();
        }
        let (f, t) = (self.show(from), self.show(to));
        let mut d = match why {
            Why::Value => Diag::error(span, format!("expected `{t}`, found `{f}`"), format!("seharusnya `{t}`, ditemukan `{f}`")),
            Why::Arg { func, param } => Diag::error(
                span,
                format!("argument `{param}` of `{func}` must be `{t}`, not `{f}`"),
                format!("argumen `{param}` dari `{func}` harus `{t}`, bukan `{f}`"),
            ),
            Why::Assign(name) => Diag::error(
                span,
                format!("`{name}` is `{t}`; cannot assign a value of type `{f}`"),
                format!("`{name}` bertipe `{t}`; tidak bisa diisi nilai bertipe `{f}`"),
            )
            .help(
                "use `var` to make a new variable with another type, or annotate the first one",
                "gunakan `var` untuk membuat variabel baru dengan tipe lain, atau beri anotasi tipe pada yang pertama",
            ),
            Why::Return(name) => Diag::error(
                span,
                format!("`{name}` returns `{t}`, but this value is `{f}`"),
                format!("`{name}` mengembalikan `{t}`, tetapi nilai ini `{f}`"),
            ),
            Why::Field(name) => Diag::error(
                span,
                format!("field `{name}` is `{t}`; cannot store a value of type `{f}`"),
                format!("atribut `{name}` bertipe `{t}`; tidak bisa menyimpan nilai bertipe `{f}`"),
            ),
            Why::Element | Why::Part => Diag::error(
                span,
                format!("elements must have one type: expected `{t}`, found `{f}`"),
                format!("semua elemen harus setipe: seharusnya `{t}`, ditemukan `{f}`"),
            ),
            Why::Mixed => Diag::error(
                span,
                format!("elements must have one type: `{t}` and `{f}` do not go together"),
                format!("semua elemen harus setipe: `{t}` dan `{f}` tidak cocok"),
            )
            .help(
                "keep the values in a tuple or a struct, or give them one type first: `[str(x) for x in values]`",
                "simpan nilainya dalam tuple atau struct, atau samakan dulu tipenya: `[str(x) for x in nilai]`",
            ),
            Why::Step => Diag::error(
                span,
                format!("the step of `range` must be `{t}`, not `{f}`"),
                format!("langkah `range` harus `{t}`, bukan `{f}`"),
            ),
            Why::Index | Why::Key => Diag::error(span, format!("the index must be `{t}`, not `{f}`"), format!("indeks harus `{t}`, bukan `{f}`")),
        };
        let (fk, tk) = (self.t.get(from), self.t.get(to));
        let number = |k: &TyK| matches!(k, TyK::Int(_) | TyK::Float(_) | TyK::Bool);
        let related = number(&fk) && number(&tk) || matches!(fk, TyK::NoneT | TyK::Optional(_));
        d = match (&fk, &tk) {
            _ if matches!(why, Why::Mixed) => d,
            (TyK::Float(_), _) if matches!(why, Why::Step) => d.help(
                "count with whole numbers and compute the value in the loop: `for i in range(10): x = i * 0.1`",
                "hitung dengan bilangan bulat dan hitung nilainya di dalam perulangan: `untuk i dalam rentang(10): x = i * 0.1`",
            ),
            _ if !related && self.class_of_field(to).is_some() => {
                let (c, field, with) = self.class_of_field(to).unwrap_or_default();
                let how = match with.contains('T') && with != "T" {
                    true => format!("self.{field}: {with} = ..."),
                    false => format!("def __init__(self, {field}: T):"),
                };
                d.help(
                    format!("a field of `{c}` has one type, which its first use fixed; to use `{c}` with several types write `class {c}[T]:` and `{how}`"),
                    format!("atribut `{c}` hanya punya satu tipe, yang ditentukan pemakaian pertamanya; agar `{c}` bisa dipakai dengan beberapa tipe tulis `class {c}[T]:` dan `{how}`"),
                )
            }
            (TyK::Nom(a, _), TyK::Nom(b, _)) if self.follows(*a, *b) => {
                let (a, b) = (self.d.ty(*a).name.to_string(), self.d.ty(*b).name.to_string());
                d.help(
                    format!("having the same methods is not enough: write `class {a}({b}):`"),
                    format!("punya metode yang sama belum cukup: tulis `class {a}({b}):`"),
                )
            }
            (TyK::Optional(x), _) if self.t.shallow(*x) == self.t.shallow(to) => d.help(
                "the value may be none: test it with `if x is not none`, or use `x ?? default` or `x!`",
                "nilainya mungkin kosong: periksa dengan `if x is not none`, atau pakai `x ?? bawaan` atau `x!`",
            ),
            (TyK::Float(_), TyK::Int(_)) if self.is_param(why).is_some() => {
                let n = self.is_param(why).unwrap_or_default().0;
                d.help = None;
                d.help(
                    format!("write `{n}: float` in the list of parameters; calls may still give an int"),
                    format!("tulis `{n}: float` di daftar parameter; pemanggilan tetap boleh memberi int"),
                )
            }
            (TyK::Float(_), TyK::Int(_)) => d.help(
                "convert it explicitly: `int(x)` drops the fraction, `round(x)` rounds",
                "ubah secara eksplisit: `int(x)` membuang pecahan, `round(x)` membulatkan",
            ),
            (TyK::Int(_), TyK::Int(k)) => {
                let n = k.name();
                d.help(format!("convert it explicitly: `{n}(x)`"), format!("ubah secara eksplisit: `{n}(x)`"))
            }
            (TyK::Nom(..), TyK::List(_)) if self.iter_elem(from).is_some() => {
                d.help("`list(g)` collects all elements of a generator", "`list(g)` mengumpulkan semua elemen generator")
            }
            (_, TyK::List(_) | TyK::Set(_) | TyK::Dict(..)) if self.holds_json(from) => {
                let f = match self.t.get(to) {
                    TyK::List(_) => "list",
                    TyK::Set(_) => "set",
                    _ => "dict",
                };
                d.help = None;
                d.help(
                    format!("`{f}(x)` makes a copy whose elements have the type that is needed"),
                    format!("`{f}(x)` membuat salinan yang elemennya bertipe seperti yang diperlukan"),
                )
            }
            (TyK::Nom(n, _), TyK::Int(_) | TyK::Float(_)) if self.is_complex(*n) && matches!(why, Why::Assign(_)) => {
                d.help = None;
                d.help("give the variable a complex number from the start: `z = 0j`", "beri variabelnya bilangan kompleks sejak awal: `z = 0j`")
            }
            (TyK::Nom(n, _), TyK::Int(_) | TyK::Float(_)) if self.is_complex(*n) => d.help(
                "take a part of the complex number, `z.real` or `abs(z)`; `cmath` has the functions for them",
                "ambil satu bagian dari bilangan kompleksnya, `z.real` atau `abs(z)`; fungsinya ada di `cmath`",
            ),
            (TyK::Str, TyK::Int(_)) => d.help("convert it with `int(x)`", "ubah dengan `int(x)`"),
            (TyK::Str, TyK::Float(_)) => d.help("convert it with `float(x)`", "ubah dengan `float(x)`"),
            (TyK::Nom(n, _), TyK::Str) if self.is_bytes(*n) => d.help("turn bytes into text with `x.decode()`", "ubah byte menjadi teks dengan `x.decode()`"),
            (_, TyK::Str) => d.help("convert it with `str(x)`", "ubah dengan `str(x)`"),
            (TyK::Str, TyK::Nom(n, _)) if self.is_bytes(*n) => {
                d.help("turn text into bytes with `x.encode()`, or write `b\"...\"`", "ubah teks menjadi byte dengan `x.encode()`, atau tulis `b\"...\"`")
            }
            (TyK::NoneT, _) => {
                let t = self.show(to);
                match why {
                    Why::Assign(_) | Why::Field(_) => {
                        d.help(format!("declare it as `{t}?` to allow none"), format!("deklarasikan sebagai `{t}?` agar boleh kosong"))
                    }
                    _ => d.help(format!("only a `{t}?` can be none"), format!("hanya `{t}?` yang boleh kosong")),
                }
            }
            (TyK::Nom(..), TyK::Int(_) | TyK::Float(_)) => {
                d.help = None;
                self.convert_help(d, from)
            }
            _ => d,
        };
        if self.coro_result(to).is_none() && !matches!(self.t.kind_ref(to), TyK::Func(..)) {
            d = self.about_coroutine(d, from);
        }
        self.diag(d);
    }

    /// The parameter that gets a new value, with its place.
    fn is_param(&mut self, why: &Why) -> Option<(Name, Span)> {
        let Why::Assign(n) = why else { return None };
        let super::exprs::Res::Var(v) = self.resolve(n) else { return None };
        let info = &self.cxr().vars[v.ix()];
        (info.kind == VarKind::Param).then_some((*n, info.span))
    }

    /// Class `a` has all methods that the abstract class or protocol `b` asks for.
    fn follows(&self, a: DeclId, b: DeclId) -> bool {
        let (a, b) = (self.d.ty(a), self.d.ty(b));
        let mut asked = b.methods.iter().filter(|(_, fs)| fs.iter().any(|f| self.d.func(*f).marks.is_abstract)).peekable();
        a.kind == TypeKind::Class && asked.peek().is_some() && asked.all(|(name, _)| a.methods.contains_key(name))
    }

    fn is_bytes(&self, d: DeclId) -> bool {
        ["bytes", "bytearray"].iter().any(|n| self.d.scopes[0].get(*n).and_then(|e| e.ty) == Some(d))
    }

    pub(super) fn is_complex(&self, d: DeclId) -> bool {
        self.d.scopes[0].get("complex").and_then(|e| e.ty) == Some(d)
    }

    pub(super) fn is_complex_type(&self, t: Ty) -> bool {
        matches!(self.t.kind_ref(t), &TyK::Nom(d, _) if self.is_complex(d))
    }

    pub(super) fn complex_type(&mut self) -> Option<Ty> {
        let d = self.d.scopes[0].get("complex")?.ty?;
        Some(self.t.mk(TyK::Nom(d, Rc::from([]))))
    }

    /// The class whose method is checked, if `t` is (part of) the inferred type of one of its fields,
    /// with the field and its type, in which `T` stands for `t`.
    fn class_of_field(&mut self, t: Ty) -> Option<(String, Name, String)> {
        let root = self.t.root(t)?;
        let me = self.insts[self.cxr().inst.ix()].self_ty?;
        let TyK::Nom(d, args) = self.t.get(me) else { return None };
        let fields = self.noms[d.0 as usize].iter().flat_map(|n| &n.fields);
        let (name, ty) = fields.into_iter().find(|f| args.is_empty() && self.t.mentions(f.1, root))?.clone();
        let (part, whole) = (self.show(t), self.show(ty));
        Some((self.d.ty(d).name.to_string(), name, whole.replacen(&part, "T", 1)))
    }

    /// Lossless conversion between int kinds.
    pub fn int_fits(from: IntKind, to: IntKind) -> bool {
        to.min() <= from.min() && from.max() <= to.max()
    }

    /// Gives an int literal expression another numeric type.
    fn adapt_literal(&mut self, mut e: TExpr, to: Ty) -> TExpr {
        match self.t.get(to) {
            TyK::Float(_) => match e.kind {
                TK::Int(v) => TExpr::new(TK::Float(v as f64), to, e.span),
                _ => {
                    let from = self.concrete(e.ty);
                    e.ty = from;
                    let span = e.span;
                    TExpr::new(TK::Cast(e.boxed()), to, span)
                }
            },
            TyK::Int(k) => {
                match &mut e.kind {
                    TK::Int(v) => {
                        if *v < k.min() || *v > k.max() {
                            let (v, n) = (*v, k.name());
                            self.err(
                                e.span,
                                format!("{v} does not fit in `{n}` ({} to {})", k.min(), k.max()),
                                format!("{v} tidak muat dalam `{n}` ({} sampai {})", k.min(), k.max()),
                            );
                        }
                    }
                    TK::Unary(_, a) => {
                        let x = std::mem::replace(&mut **a, TExpr::error(e.span));
                        **a = self.adapt_literal(x, to);
                    }
                    TK::Binary(_, a, b) => {
                        let x = std::mem::replace(&mut **a, TExpr::error(e.span));
                        **a = self.adapt_literal(x, to);
                        let x = std::mem::replace(&mut **b, TExpr::error(e.span));
                        **b = self.adapt_literal(x, to);
                    }
                    _ => {}
                }
                e.ty = to;
                e
            }
            _ => e,
        }
    }

    /// Converts `e` to type `to` where the language allows it, else reports an error.
    pub fn coerce(&mut self, e: TExpr, to: Ty, why: &Why) -> TExpr {
        // A known type that is the same one, and not that of values of any kind, needs no second look.
        let from = self.t.shallow(e.ty);
        if from == self.t.shallow(to) && !matches!(self.t.kind_ref(from), TyK::Var(_)) && !self.is_json(from) {
            return e;
        }
        if matches!(why, Why::Return(_) | Why::Assign(_) | Why::Field(_)) && self.is_inferred(to) {
            self.note_number(e.span, e.ty, to);
        }
        let e = self.function_beside(e, to);
        if self.takes_any(e.ty, to, why, e.span) || self.grows_to_any(e.ty, to, why, e.span) {
            let span = e.span;
            return self.try_coerce(e, to).unwrap_or(TExpr::error(span));
        }
        let e = match self.try_coerce(e, to) {
            // Only the type that a test found out fits.
            Err(e) if self.hope(&e).is_some() => self.hoped(e),
            Err(e) => e,
            Ok(e) => return e,
        };
        match self.try_coerce(e, to) {
            Ok(e) => e,
            // Checked again later with the right type.
            Err(e) if self.grows_to_float(e.ty, to, why) => TExpr { ty: to, ..e },
            Err(e) if self.fits_copied(&e, to) => self.collected(e, to),
            Err(e) if self.widen(e.ty, to, why, e.span) => {
                let span = e.span;
                self.try_coerce(e, to).unwrap_or(TExpr::error(span))
            }
            Err(e) if to == INT && matches!(why, Why::Index) && *self.t.kind_ref(e.ty) == TyK::Bool => self.cast(e, INT),
            Err(e) if to == INT && self.stands_for_index(e.ty, why) => {
                let span = e.span;
                let n = self.method_call_typed(e, "__index__", vec![], span);
                self.coerce(n, INT, &Why::Value)
            }
            Err(e) => match self.present(e, to, why) {
                Ok(e) => e,
                Err(e) => {
                    self.mismatch(e.span, e.ty, to, why);
                    TExpr::error(e.span)
                }
            },
        }
    }

    /// A value that may be none for a place that only takes values, if everything else fits.
    pub(super) fn present(&mut self, e: TExpr, to: Ty, why: &Why) -> Result<TExpr, TExpr> {
        let &TyK::Optional(t) = self.t.kind_ref(e.ty) else { return Err(e) };
        if !self.lenient() || matches!(self.t.kind_ref(to), TyK::Optional(_)) {
            return Err(e);
        }
        let want = self.python_name(to);
        let text = match why {
            Why::Arg { func, param } => format!("argument '{param}' of {func}() must be {want}, not None"),
            Why::Index if to == INT => "list indices must be integers or slices, not NoneType".into(),
            Why::Return(f) => format!("{f}() must return {want}, not None"),
            Why::Assign(n) | Why::Field(n) => format!("'{n}' must be {want}, not None"),
            _ => format!("this must be {want}, not None"),
        };
        let how = Use::Other(text);
        let value = self.or_raise(e.clone(), t, &how);
        match self.try_coerce(value, to) {
            Ok(x) => {
                self.warn_none(&e, &how);
                Ok(x)
            }
            Err(_) => Err(e),
        }
    }

    /// `list(circles)` where a `list[Shape]` is expected.
    pub(super) fn fits_copied(&mut self, e: &TExpr, to: Ty) -> bool {
        is_new_list(self, e) && self.fits_items(e.ty, to)
    }

    /// A `list[Circle]` whose elements can be put into a `list[Shape]`.
    fn fits_items(&mut self, from: Ty, to: Ty) -> bool {
        let (TyK::List(a), TyK::List(b)) = (self.t.get(from), self.t.get(to)) else { return false };
        let (a, b) = (self.concrete(a), self.concrete(b));
        self.is_class(a) && self.is_class(b) && a != b && self.upcast_path(a, b).is_some()
    }

    /// `size /= 1024` where the call gave an int for the parameter `size`: it is a float from the start, like a
    /// variable that begins with an int literal. The same with a complex number.
    fn grows_to_float(&mut self, from: Ty, to: Ty, why: &Why) -> bool {
        let complex = self.is_complex_type(from);
        let to = self.t.shallow(to);
        if !(complex && to == FLOAT || (complex || self.t.shallow(from) == FLOAT) && to == INT) {
            return false;
        }
        let Some(at) = self.is_param(why).map(|p| p.1).filter(|at| self.is_untyped_param(*at)) else { return false };
        let place = Origin { span: at, owner: Owner::Inst(self.cxr().inst.0) };
        if complex { self.t.dynamic.push(place) } else { self.t.restarts.push(place) }
        true
    }

    /// The function being checked says nothing about the type of this parameter.
    pub(super) fn is_untyped_param(&self, at: Span) -> bool {
        let InstKind::Fn(f) = self.insts[self.cxr().inst.ix()].kind else { return false };
        let d = self.d.func(f);
        !d.is_std && d.def.params.iter().any(|p| p.name.span == at && p.ty.is_none() && !p.star && !p.rest)
    }

    /// `xs[n]`, `range(n)` where the class of `n` has `__index__`.
    fn stands_for_index(&mut self, ty: Ty, why: &Why) -> bool {
        let place = match why {
            Why::Index => true,
            Why::Arg { func, .. } => matches!(&**func, "range" | "chr"),
            _ => false,
        };
        place && self.find_method(ty, "__index__", Some(0)).is_some()
    }

    pub fn try_coerce(&mut self, mut e: TExpr, to: Ty) -> Result<TExpr, TExpr> {
        let sto = self.t.shallow(to);
        let sfrom = self.t.shallow(e.ty);
        if sfrom == sto {
            return Ok(e);
        }
        let (kf, kt) = (self.t.get(sfrom), self.t.get(sto));
        if matches!(kf, TyK::Error) || matches!(kt, TyK::Error) {
            self.t.unify(e.ty, to);
            return Ok(TExpr { ty: to, ..e });
        }
        if matches!(kf, TyK::Never) {
            return Ok(self.never_as(e, to));
        }
        if matches!(kf, TyK::Unit) {
            if matches!(kt, TyK::Unit) {
                return Ok(e);
            }
            let none = self.no_value(e);
            // `return log(x)` in a function with `-> str`
            let declared = matches!(none.kind, TK::Block(..)) && matches!(kt, TyK::Str | TyK::Int(_) | TyK::Float(_) | TyK::Bool | TyK::List(_) | TyK::Set(_) | TyK::Dict(..) | TyK::Tuple(_));
            return match none.kind {
                TK::Block(ss, _) if declared => {
                    let ty = self.t.optional(to);
                    Err(exprs::block(ss, TExpr::new(TK::None, ty, none.span)))
                }
                kind => Ok(TExpr { kind, ..none }),
            };
        }
        if self.looped.contains(&e.span) && is_bare(&e) && !self.t.has_vars(sto) {
            // `for x in graph.get(node, ()):` with a dict of lists: nobody sees which kind of empty it is.
            if matches!(kt, TyK::List(_) | TyK::Set(_) | TyK::Dict(..)) {
                return Ok(self.empty_container(to, e.span));
            }
            if self.long_tuple(sto).is_some() {
                return Ok(self.empty_tuple(to, e.span));
            }
        }
        // `return func(*args)` in a decorator, where `func` has no result and others give a text
        if matches!(kt, TyK::Optional(_)) && self.is_nothing(sfrom) && !self.is_nothing(sto) && !self.t.has_vars(sto) {
            let span = e.span;
            return Ok(exprs::block(vec![TStmt { kind: TS::Expr(e), span }], TExpr::new(TK::None, to, span)));
        }
        // The target is the type of a variable that started as an int literal.
        if self.t.lit_var(to).is_some() {
            if e.is_literal_int() && self.t.open_lit(e.ty) {
                self.t.unify(e.ty, to);
                return Ok(e);
            }
            match kf {
                TyK::Float(_) => {
                    if *self.t.kind_ref(sto) == TyK::Int(IntKind::I64) || self.t.open_lit(to) {
                        self.t.promote(to, FLOAT);
                        if self.t.shallow(to) == INT {
                            // Checked again later with the right type.
                            return Ok(TExpr { ty: to, ..e });
                        }
                    }
                    return self.try_coerce_known(e, to);
                }
                TyK::Int(_) => {
                    self.concrete(to);
                    return self.try_coerce_known(e, to);
                }
                _ => {}
            }
        }
        if let (TK::Float(_), TyK::Float(FloatKind::F32)) = (&e.kind, &kt) {
            return Ok(TExpr { ty: to, ..e });
        }
        if self.t.open_lit(e.ty) {
            if e.is_literal_int() && matches!(kt, TyK::Int(_) | TyK::Float(_)) {
                return Ok(self.adapt_literal(e, to));
            }
            if !matches!(kt, TyK::Var(_) | TyK::Optional(_)) {
                e.ty = self.concrete(e.ty);
            }
        }
        self.try_coerce_known(e, to)
    }

    /// The type of a list or dict literal's elements when they have nothing else in common.
    pub fn mixed_type(&mut self) -> Option<Ty> {
        let module = self.cxr().env.module;
        // `asdict` goes through the prelude for the data classes inside.
        let known = match module {
            crate::modules::PRELUDE => self.d.json.iter().copied().flatten().next(),
            m => self.d.json.get(m.0 as usize).copied().flatten(),
        };
        let json = known?;
        Some(self.t.mk(TyK::Nom(json, Rc::from([]))))
    }

    /// `Json` does not turn into a plain type on its own.
    pub fn convert_help(&mut self, d: Diag, from: Ty) -> Diag {
        if d.help.is_some() || self.from_hook(from).is_none() || self.find_method(from, "__float__", None).is_none() {
            return d;
        }
        if matches!(self.t.kind_ref(from), &TyK::Nom(n, _) if self.is_bytes(n)) {
            return d.help("turn bytes into text with `x.decode()`", "ubah byte menjadi teks dengan `x.decode()`");
        }
        d.help("convert it with `int(...)`, `float(...)` or `str(...)`", "ubah dengan `int(...)`, `float(...)`, atau `str(...)`")
    }

    /// The type of the dict or list that an object of a class like `OrderedDict` or `class Stack(list)` keeps.
    pub fn container_in(&mut self, ty: Ty) -> Option<Ty> {
        if self.cxr().env.is_std {
            return None;
        }
        let (f, owner) = self.find_method(ty, "__held__", Some(0))?;
        let decl = self.d.func(f);
        if !self.loaded.mods[decl.module.0 as usize].is_std {
            return None;
        }
        let (te, module) = (decl.def.ret.clone()?, decl.module);
        let env = self.owner_generics(f, owner);
        Some(self.lower_type_in(&te, module, &env))
    }

    /// The static method `__from__` of a type, which makes it accept values of other types.
    pub fn from_hook(&mut self, to: Ty) -> Option<(FnId, Ty)> {
        let &TyK::Nom(d, _) = self.t.kind_ref(to) else { return None };
        let f = *self.d.ty(d).methods.get("__from__")?.first()?;
        self.d.func(f).is_static.then_some((f, to))
    }

    /// The type written at the parameter of a hook that `from_hook` found.
    pub fn hook_param(&mut self, f: FnId, owner: Ty) -> Option<Ty> {
        let decl = self.d.func(f);
        if !decl.def.generics.is_empty() {
            return None;
        }
        let te = decl.params().first()?.ty.clone()?;
        let module = decl.module;
        let env = self.owner_generics(f, owner);
        Some(self.lower_type_in(&te, module, &env))
    }

    /// `rows = [tuple(xs)]` and then `rows.append([1, 2])`: where nobody has declared a tuple, a list stays one.
    fn another_kind(&mut self, from: Ty, to: Ty) -> bool {
        let collection = |s: &mut Self, t: Ty| match s.t.get(t) {
            TyK::List(_) | TyK::Set(_) | TyK::Dict(..) | TyK::Str => true,
            TyK::Nom(..) => s.long_tuple(t).is_none() && !s.is_named_tuple(t) && !s.is_json(t),
            _ => false,
        };
        if self.long_tuple(to).is_some() { collection(self, from) } else { self.is_frozenset(to) && !self.is_frozenset(from) && collection(self, from) }
    }

    fn is_frozenset(&self, t: Ty) -> bool {
        matches!(self.t.kind_ref(t), &TyK::Nom(d, _) if &*self.d.ty(d).name == "frozenset" && self.is_std_mod(self.d.ty(d).module))
    }

    /// `need <= frozenset(have)`: a set beside a frozen one becomes one, too.
    pub(super) fn both_frozen(&mut self, a: TExpr, b: TExpr) -> (TExpr, TExpr) {
        let sets = [a.ty, b.ty].map(|t| matches!(self.t.kind_ref(t), TyK::Set(_)));
        let to = match sets {
            [true, false] if self.is_frozenset(b.ty) => b.ty,
            [false, true] if self.is_frozenset(a.ty) => a.ty,
            _ => return (a, b),
        };
        let Some((f, owner)) = self.from_hook(to) else { return (a, b) };
        let span = a.span;
        if sets[0] { (self.call_static(f, owner, vec![a], span), b) } else { (a, self.call_static(f, owner, vec![b], span)) }
    }

    fn try_coerce_known(&mut self, e: TExpr, to: Ty) -> Result<TExpr, TExpr> {
        // null as a `str?` is none.
        let opens = matches!(self.t.kind_ref(to), TyK::Optional(_)) && self.is_json(e.ty);
        let e = if opens { self.from_json(e, to) } else { Err(e) };
        let e = match e.or_else(|e| self.try_coerce_plain(e, to)) {
            Err(e) if !matches!(e.kind, TK::Error) => e,
            done => return done,
        };
        if self.outcome(e.ty).is_some_and(|t| self.t.zonk(t) == self.t.zonk(to)) {
            return Ok(self.settled(e));
        }
        let e = match self.plain_generator(e, to) {
            Err(e) => e,
            done => return done,
        };
        if self.is_called_object(e.ty, to) {
            let span = e.span;
            return Ok(self.called_object(e, to, span));
        }
        let Some((f, owner)) = self.from_hook(to) else { return self.from_json(e, to) };
        if !self.cxr().env.is_std && self.is_inferred(to) && self.another_kind(e.ty, to) {
            return Err(e);
        }
        let span = e.span;
        if self.waits_for_keys(&e, to) {
            return Ok(TExpr::new(TK::Zero, to, span));
        }
        self.opens_dict(&e, to);
        self.shares(&e, to);
        if let Some(v) = self.json_variant(e.ty, to) {
            return Ok(TExpr::new(TK::EnumLit(v, vec![e]), to, span));
        }
        if self.is_json(to) && matches!(self.t.kind_ref(e.ty), TyK::Func(..)) && !self.strict {
            return self.function_value(e.clone(), span).ok_or(e);
        }
        if self.is_json(to) && !self.strict && !self.cxr().env.is_std {
            self.any_parts(e.ty, to);
        }
        // In the library `__from_tuple__` tells a tuple from a list.
        let of_tuple = match (self.t.get(e.ty), self.t.get(to)) {
            (TyK::Tuple(_), TyK::Nom(d, _)) => self.d.ty(d).methods.get("__from_tuple__").and_then(|m| m.first().copied()),
            _ => None,
        };
        let f = of_tuple.unwrap_or(f);
        let long = self.long_tuple(to);
        let e = match self.t.get(e.ty) {
            // `none` alone has no type yet.
            TyK::NoneT => none_as(e, self.t.optional(INT)),
            TyK::Nom(..) if self.t.zonk(e.ty) == self.t.zonk(to) => return Err(e),
            // A tuple may mix types, generic code cannot walk through it: it becomes a list.
            TyK::Tuple(ts) if of_tuple.is_some() || self.d.func(f).params().first().is_some_and(|p| p.ty.is_none()) => {
                let (st, r) = self.temp("t", e);
                let mut items = vec![];
                for (i, t) in ts.iter().enumerate() {
                    let x = TExpr::new(TK::TupleField(r.clone().boxed(), i as u32), *t, span);
                    items.push(self.coerce(x, long.unwrap_or(to), &Why::Element));
                }
                let ty = self.t.list(long.unwrap_or(to));
                TExpr::new(TK::Block(vec![st], TExpr::new(TK::ListLit(items), ty, span).boxed()), ty, span)
            }
            _ => match (long, self.long_tuple(e.ty)) {
                (Some(to), Some(from)) if self.t.zonk(from) != self.t.zonk(to) && !self.t.has_vars(to) && !self.t.has_vars(from) => {
                    let fits = self.is_json(to) && self.can_be_any(from) || self.join_types(from, to).is_some_and(|t| self.t.zonk(t) == self.t.zonk(to));
                    if !fits {
                        return Err(e);
                    }
                    self.long_items(e, to)
                }
                _ => e,
            },
        };
        // The error names the type that is wanted here, not the parameter of `__from__`.
        let e = match self.hook_param(f, owner) {
            Some(param) => self.try_coerce_plain(e, param)?,
            None => e,
        };
        Ok(self.call_static(f, owner, vec![e], span))
    }

    fn try_coerce_plain(&mut self, e: TExpr, to: Ty) -> Result<TExpr, TExpr> {
        let span = e.span;
        let sto = self.t.shallow(to);
        let sfrom = self.t.shallow(e.ty);
        if sfrom == sto {
            return Ok(e);
        }
        let (kf, kt) = (self.t.get(sfrom), self.t.get(sto));
        match (&kf, &kt) {
            (TyK::NoneT, TyK::Optional(_) | TyK::Step(_) | TyK::Weak(_)) => Ok(none_as(e, to)),
            (TyK::NoneT, TyK::Var(_)) => {
                let v = self.open(span, 0);
                let o = self.t.optional(v);
                if self.t.unify(sto, o) { Ok(none_as(e, to)) } else { Err(e) }
            }
            (_, TyK::Weak(c)) => {
                let target = self.t.optional(*c);
                let e = self.try_coerce(e, target)?;
                Ok(TExpr::new(TK::WeakMake(e.boxed()), to, span))
            }
            (TyK::Optional(a), TyK::Optional(b)) => {
                if self.is_class(*a) && self.is_class(*b) {
                    if let Some(up) = self.upcast_path(*a, *b) {
                        return if up { Ok(TExpr::new(TK::Upcast(e.boxed()), to, span)) } else { Ok(e) };
                    }
                    return Err(e);
                }
                if self.t.unify(*a, *b) {
                    return Ok(e);
                }
                let (a, b) = (*a, *b);
                let json = self.is_json(b) && self.can_be_any(a) && !self.strict;
                if !json && !matches!((self.t.get(a), self.t.get(b)), (TyK::Int(_), TyK::Int(_) | TyK::Float(_))) {
                    return Err(e);
                }
                // An `int?` as a `float?` or as a `Json?`
                let (st, r) = self.temp("o", e);
                match self.try_coerce(unwrap(r.clone(), a, false), b) {
                    Ok(x) => {
                        let none = TExpr::new(TK::None, to, span).boxed();
                        let some = TExpr::new(TK::Some(x.boxed()), to, span).boxed();
                        Ok(block(vec![st], TExpr::new(TK::Cond(is_none(r).boxed(), none, some), to, span)))
                    }
                    Err(_) => Err(TExpr { kind: TK::Error, ty: self.t.optional(a), span }),
                }
            }
            // `self.head.next = node` says that `node` is one, not that it may be none.
            (TyK::Var(_), TyK::Optional(b)) if !self.t.open_lit(sfrom) => {
                if self.t.unify(e.ty, *b) { Ok(TExpr::new(TK::Some(e.boxed()), to, span)) } else { Err(e) }
            }
            (_, TyK::Optional(b)) => {
                let b = *b;
                let inner = self.try_coerce(e, b)?;
                Ok(TExpr::new(TK::Some(inner.boxed()), to, span))
            }
            (TyK::Func(..), TyK::Var(_)) if self.any_functions && !self.t.open_lit(sto) && !self.cxr().env.is_std && !self.keeps_type(&e) => {
                let Some(json) = self.program_json().filter(|j| self.t.unify(sto, *j)) else { return Err(e) };
                self.function_value(e.clone(), span).map(|x| TExpr { ty: json, ..x }).ok_or(e)
            }
            (_, TyK::Var(_)) | (TyK::Var(_), _) => {
                if self.t.unify(e.ty, to) {
                    Ok(TExpr { ty: to, ..e })
                } else {
                    Err(e)
                }
            }
            (TyK::Nom(..), TyK::Int(_) | TyK::Float(_) | TyK::Str) if self.is_plain_enum(e.ty) => {
                let e = self.method_call_typed(e, "__plain__", vec![], span);
                self.try_coerce(e, to)
            }
            (TyK::Nom(..), TyK::Dict(..) | TyK::List(_)) if self.container_in(e.ty).is_some_and(|t| self.t.unify(t, sto)) => {
                let e = self.method_call_typed(e, "__held__", vec![], span);
                self.try_coerce(e, to)
            }
            (TyK::Int(a), TyK::Int(b)) if Self::int_fits(*a, *b) => Ok(self.cast(e, to)),
            (TyK::Int(_), TyK::Float(_)) => Ok(self.cast(e, to)),
            (TyK::Float(FloatKind::F32), TyK::Float(FloatKind::F64)) => Ok(self.cast(e, to)),
            (TyK::Nom(..), TyK::Nom(..)) if self.is_class(sfrom) && self.is_class(sto) => match self.upcast_path(sfrom, sto) {
                Some(true) => Ok(TExpr::new(TK::Upcast(e.boxed()), to, span)),
                Some(false) => Ok(e),
                None => Err(e),
            },
            (TyK::Tuple(a), TyK::Tuple(b)) if a.len() == b.len() => {
                let (a, b) = (a.clone(), b.clone());
                if let TK::TupleLit(items) = e.kind {
                    let mut out = vec![];
                    for (x, t) in items.into_iter().zip(b.iter()) {
                        match self.try_coerce(x, *t) {
                            Ok(x) => out.push(x),
                            Err(_) => return Err(TExpr { kind: TK::Error, ty: e.ty, span }),
                        }
                    }
                    return Ok(TExpr::new(TK::TupleLit(out), to, span));
                }
                if a.iter().zip(b.iter()).all(|(x, y)| self.same_or_open(*x, *y)) && self.t.unify(e.ty, to) {
                    return Ok(e);
                }
                // Convert element by element.
                let ty = e.ty;
                let (st, r) = self.temp("t", e);
                let mut out = vec![];
                for (i, t) in b.iter().enumerate() {
                    let x = TExpr::new(TK::TupleField(r.clone().boxed(), i as u32), a[i], span);
                    match self.try_coerce(x, *t) {
                        Ok(x) => out.push(x),
                        Err(_) => return Err(TExpr { kind: TK::Error, ty, span }),
                    }
                }
                let lit = TExpr::new(TK::TupleLit(out), to, span);
                Ok(TExpr::new(TK::Block(vec![st], lit.boxed()), to, span))
            }
            (TyK::Func(ps, r), TyK::Func(qs, q)) => {
                let mark = self.t.mark();
                if self.t.unify(e.ty, to) {
                    return Ok(e);
                }
                self.t.rollback(mark);
                // A function that returns a `Dog` is one that returns an `Animal`.
                if ps.len() == qs.len() && self.is_class(*r) && self.is_class(*q) {
                    let up = self.upcast_path(*r, *q);
                    if up.is_some() && ps.iter().zip(qs.iter()).all(|(p, q)| self.t.unify(*p, *q)) {
                        return Ok(if up == Some(true) { TExpr::new(TK::Upcast(e.boxed()), to, span) } else { e });
                    }
                    self.t.rollback(mark);
                }
                if self.is_json(*q) {
                    self.concrete(*r);
                    // Parameters without a type yet are those of the other function.
                    for (p, q) in ps.iter().zip(qs.iter()) {
                        if self.t.has_vars(*p) || self.t.has_vars(*q) {
                            self.t.unify(*p, *q);
                        }
                    }
                }
                let mark = self.t.mark();
                for (p, q) in ps.iter().zip(qs.iter()) {
                    if self.t.has_vars(*p) || self.t.has_vars(*q) {
                        self.t.unify(*p, *q);
                    }
                }
                // `def hit(): score += 1` among functions that give a `str?`: it gives none.
                let gives_none = self.is_unit(*r) && !self.strict && !self.cxr().env.is_std && matches!(self.t.kind_ref(*q), TyK::Optional(_));
                let fits = ps.len() == qs.len()
                    && (*q == UNIT || gives_none || self.stands_for(*r, *q))
                    && qs.iter().zip(ps.iter()).all(|(q, p)| self.stands_for(*q, *p));
                if !fits {
                    self.t.rollback(mark);
                    return Err(e);
                }
                self.callback_result(*r, *q, span);
                // A closure around it converts the arguments and the result.
                let (st, f) = self.temp("f", e);
                let TK::Var(v) = f.kind else { return Err(f) };
                let f = self.lambda(LamSrc::Method(v, "__call__".into()), Some(to), span);
                Ok(TExpr::new(TK::Block(vec![st], f.boxed()), to, span))
            }
            _ => {
                if self.t.unify(e.ty, to) { Ok(e) } else { Err(e) }
            }
        }
    }

    fn is_unit(&self, t: Ty) -> bool {
        *self.t.kind_ref(t) == TyK::Unit
    }

    /// Every value of type `a` can be used as a `b`.
    fn stands_for(&mut self, a: Ty, b: Ty) -> bool {
        let (a, b) = (self.t.zonk(a), self.t.zonk(b));
        match (self.t.get(a), self.t.get(b)) {
            _ if a == b => true,
            (TyK::Unit | TyK::Var(_), _) | (_, TyK::Unit | TyK::Var(_)) => false,
            (_, TyK::Optional(_)) if self.is_nothing(a) => true,
            (TyK::Optional(a), TyK::Optional(b)) => self.stands_for(a, b),
            (_, TyK::Optional(b)) => self.stands_for(a, b),
            (TyK::Int(a), TyK::Int(b)) => Self::int_fits(a, b),
            (TyK::Int(_), TyK::Float(_)) => true,
            _ if self.is_json(b) => self.can_be_any(a),
            _ => self.is_class(a) && self.is_class(b) && self.upcast_path(a, b).is_some(),
        }
    }

    fn same_or_open(&self, a: Ty, b: Ty) -> bool {
        let (a, b) = (self.t.shallow(a), self.t.shallow(b));
        a == b || self.t.has_vars(a) || self.t.has_vars(b)
    }

    pub fn cast(&mut self, e: TExpr, to: Ty) -> TExpr {
        let span = e.span;
        TExpr::new(TK::Cast(e.boxed()), to, span)
    }

    /// A call that never returns, used where a value is expected.
    pub(super) fn never_as(&mut self, e: TExpr, to: Ty) -> TExpr {
        let span = e.span;
        if *self.t.kind_ref(to) == TyK::Unit {
            return e;
        }
        let opt = self.t.optional(to);
        let none = TExpr::new(TK::None, opt, span);
        let value = if matches!(self.t.kind_ref(to), TyK::Optional(_) | TyK::Weak(_)) {
            TExpr { ty: to, ..none }
        } else {
            TExpr::new(TK::Unwrap(none.boxed(), true), to, span)
        };
        TExpr::new(TK::Block(vec![TStmt { kind: TS::Expr(e), span }], value.boxed()), to, span)
    }

    /// `Some(true)` when `sub` is a proper subclass of `base`, `Some(false)` when they are equal.
    pub fn upcast_path(&mut self, sub: Ty, base: Ty) -> Option<bool> {
        let &TyK::Nom(target, _) = self.t.kind_ref(base) else { return None };
        let mut at = sub;
        let mut moved = false;
        loop {
            let &TyK::Nom(d, _) = self.t.kind_ref(at) else { return None };
            if d == target {
                return self.t.unify(at, base).then_some(moved);
            }
            if self.d.real(d) == target {
                let real = self.real_type(at);
                return self.t.unify(real, base).then_some(true);
            }
            at = self.base_type(at)?;
            moved = true;
        }
    }

    // -------------------------------------------------------- common types

    /// Common type of two values that meet in a list literal, a conditional expression, ...
    pub fn join_types(&mut self, a: Ty, b: Ty) -> Option<Ty> {
        let mark = self.t.mark();
        if let Some(t) = self.join_plain(a, b) {
            return Some(t);
        }
        if self.from_hook(a).is_none() && self.from_hook(b).is_none() {
            return self.join_lengths(a, b);
        }
        self.t.rollback(mark);
        // `tuple[str, ...]` with `tuple[int, ...]` or with a number
        for (x, y) in [(a, b), (b, a)] {
            let Some(elem) = self.long_tuple(x) else { continue };
            let fits = match self.t.get(y) {
                TyK::Tuple(ts) => ts.is_empty() || self.all_fit(&ts, elem),
                // The columns of a table: `("Name", "Apple")` and `("Qty", 3)`.
                TyK::Nom(..) if self.is_json(elem) => self.long_tuple(y).is_some_and(|t| self.can_be_any(t)),
                TyK::Nom(..) if self.long_tuple(y).is_some_and(|t| self.is_json(t) && self.can_be_any(elem)) => continue,
                _ => false,
            };
            return fits.then_some(x);
        }
        let is_std = self.cxr().env.is_std;
        [(a, b), (b, a)].into_iter().find(|(x, y)| self.can_make(*x, *y) && (is_std || !self.another_kind(*y, *x))).map(|(x, _)| x)
    }

    /// `to` has a `__from__` that may take a value of type `t`: that of `Decimal` declares that it wants an int.
    fn can_make(&mut self, to: Ty, t: Ty) -> bool {
        let Some((f, _)) = self.from_hook(to) else { return false };
        if let Some(elem) = self.frozen(to) {
            let of = match self.t.get(t) {
                TyK::Set(u) => Some(u),
                _ => self.frozen(t),
            };
            return of.is_some_and(|u| self.t.has_vars(u) || self.stands_for(u, elem));
        }
        let Some(want) = self.hook_param(f, to) else { return true };
        let t = match self.t.get(t) {
            TyK::Optional(t) => t,
            _ => t,
        };
        self.t.has_vars(t) || self.stands_for(t, want)
    }

    /// The type of the elements of a `frozenset`
    fn frozen(&self, t: Ty) -> Option<Ty> {
        let TyK::Nom(d, args) = self.t.get(t) else { return None };
        let decl = self.d.ty(d);
        (&*decl.name == "frozenset" && decl.module == crate::modules::PRELUDE).then(|| args[0])
    }

    fn join_plain(&mut self, a: Ty, b: Ty) -> Option<Ty> {
        let (sa, sb) = (self.t.shallow(a), self.t.shallow(b));
        if sa == sb {
            return Some(a);
        }
        let (la, lb) = (self.t.open_lit(a), self.t.open_lit(b));
        let (ka, kb) = (self.t.get(sa), self.t.get(sb));
        match (&ka, &kb) {
            (TyK::Error | TyK::Never, _) => Some(b),
            (_, TyK::Error | TyK::Never) => Some(a),
            _ if la && lb => self.t.unify(a, b).then_some(a),
            (_, TyK::Float(_)) if la => Some(b),
            (TyK::Float(_), _) if lb => Some(a),
            (_, TyK::Int(_)) if la => Some(b),
            (TyK::Int(_), _) if lb => Some(a),
            (TyK::NoneT, TyK::Optional(_)) => Some(b),
            (TyK::Optional(_), TyK::NoneT) => Some(a),
            (TyK::NoneT, _) => Some(self.t.optional(b)),
            (_, TyK::NoneT) => Some(self.t.optional(a)),
            (TyK::Var(_), _) if !la => self.t.unify(a, b).then_some(a),
            (_, TyK::Var(_)) if !lb => self.t.unify(a, b).then_some(a),
            (TyK::Optional(_), TyK::Optional(_)) if self.is_nothing(sa) => Some(b),
            (TyK::Optional(_), TyK::Optional(_)) if self.is_nothing(sb) => Some(a),
            (TyK::Optional(_), _) if self.is_nothing(sa) && self.can_be_any(b) => Some(self.t.optional(b)),
            (_, TyK::Optional(_)) if self.is_nothing(sb) && self.can_be_any(a) => Some(self.t.optional(a)),
            (TyK::Optional(x), TyK::Optional(y)) => {
                let j = self.join_types(*x, *y)?;
                Some(self.t.optional(j))
            }
            (TyK::Optional(x), _) => {
                let j = self.join_types(*x, b)?;
                Some(self.t.optional(j))
            }
            (_, TyK::Optional(y)) => {
                let j = self.join_types(a, *y)?;
                Some(self.t.optional(j))
            }
            (TyK::Int(x), TyK::Int(y)) => {
                if Self::int_fits(*x, *y) {
                    Some(b)
                } else if Self::int_fits(*y, *x) {
                    Some(a)
                } else {
                    // The smallest signed kind that holds both, if there is one.
                    [IntKind::I16, IntKind::I32, IntKind::I64]
                        .into_iter()
                        .find(|k| Self::int_fits(*x, *k) && Self::int_fits(*y, *k))
                        .map(|k| self.t.int(k))
                }
            }
            (TyK::Int(_), TyK::Float(_)) => Some(b),
            (TyK::Float(_), TyK::Int(_)) => Some(a),
            (TyK::Float(_), TyK::Float(_)) => Some(FLOAT),
            (TyK::Nom(..), TyK::Nom(..)) if self.is_class(sa) && self.is_class(sb) => {
                let mut at = Some(sa);
                let mut found = None;
                while let Some(c) = at {
                    let real = self.real_type(c);
                    if self.upcast_path(sb, real).is_some() {
                        // `raise` needs an error, which `class Late(Retry, NetError)` is by its other base class.
                        if self.d.error_class.is_none_or(|e| self.d_of(real).is_some_and(|d| self.d.is_a(d, e))) {
                            return Some(real);
                        }
                        found = found.or(Some(real));
                    }
                    at = self.base_type(c);
                }
                if found.is_none() {
                    self.note_apart(sa, sb);
                }
                found
            }
            (TyK::Func(x, r), TyK::Func(y, q)) if x.len() == y.len() && self.is_class(*r) && self.is_class(*q) => {
                let (x, y, r, q) = (x.clone(), y.clone(), *r, *q);
                if !x.iter().zip(y.iter()).all(|(p, q)| self.t.unify(*p, *q)) {
                    return None;
                }
                let r = self.join_types(r, q)?;
                Some(self.t.func(x.to_vec(), r))
            }
            // One gives a value and the other nothing, which is none.
            (TyK::Func(x, r), TyK::Func(y, q)) if x.len() == y.len() && self.is_unit(*r) != self.is_unit(*q) && !self.strict && !self.cxr().env.is_std => {
                let (x, y, r) = (x.clone(), y.clone(), if self.is_unit(*r) { *q } else { *r });
                if !self.can_be_any(r) || !x.iter().zip(y.iter()).all(|(p, q)| self.t.unify(*p, *q)) {
                    return None;
                }
                let r = self.t.optional(r);
                Some(self.t.func(x.to_vec(), r))
            }
            // One gives an int and the other a float or a str: closures around them convert the results.
            (TyK::Func(x, r), TyK::Func(y, q)) if x.len() == y.len() && self.can_be_any(*r) && self.can_be_any(*q) => {
                let (x, y, r, q) = (x.clone(), y.clone(), *r, *q);
                if !x.iter().zip(y.iter()).all(|(p, q)| self.t.unify(*p, *q)) {
                    return None;
                }
                // `{"n": len, "average": mean}`: every result keeps its type.
                let numbers = [r, q].map(|t| self.t.get(t));
                let apart = matches!(numbers, [TyK::Int(_), TyK::Float(_)] | [TyK::Float(_), TyK::Int(_)]) && !self.strict && !self.cxr().env.is_std;
                let any = if apart { self.program_json() } else { None };
                let r = if any.is_some() { any? } else { self.join_types(r, q)? };
                Some(self.t.func(x.to_vec(), r))
            }
            (TyK::Tuple(x), TyK::Tuple(y)) if x.len() == y.len() => {
                let (x, y) = (x.clone(), y.clone());
                let mut out = vec![];
                for (p, q) in x.iter().zip(y.iter()) {
                    out.push(self.join_types(*p, *q)?);
                }
                Some(self.t.tuple(out))
            }
            // `[(1,), (1, 2)]` holds tuples of any length.
            (TyK::Tuple(x), TyK::Tuple(y)) => {
                let mut all = x[0];
                for t in x[1..].iter().chain(y.iter()) {
                    all = self.join_types(all, *t)?;
                }
                let any = self.d.scopes[0].get("__Tuple").and_then(|e| e.ty)?;
                Some(self.t.mk(TyK::Nom(any, vec![all].into())))
            }
            _ => self.t.unify(a, b).then_some(a),
        }
    }

    // ------------------------------------------------------ needed methods

    pub(super) fn prelude_fn(&self, name: &str) -> Option<FnId> {
        self.d.scopes[0].get(name).and_then(|e| e.funcs.first().copied())
    }

    /// Makes sure that `op` works on type `ty`, checking the methods it uses.
    pub fn need(&mut self, op: Op, ty: Ty, span: Span) {
        self.check_op(op, ty, span);
    }

    /// The key of a literal. `expected`: its type has been checked where it was written, or else the last round has found
    /// it out, and then nobody has looked at it yet.
    pub(super) fn need_key(&mut self, ty: Ty, expected: bool, span: Span) {
        match expected {
            true => {
                self.told_keys.insert(span);
                self.needs.push((Op::Hash, ty, span));
            }
            false => self.need(Op::Hash, ty, span),
        }
    }

    fn check_op(&mut self, op: Op, ty: Ty, span: Span) -> bool {
        let ty = self.settle(ty);
        if op == Op::Del {
            if self.t.has_vars(ty) {
                self.needs.push((op, ty, span));
                return true;
            }
            if let Some(i) = self.op_method(op, ty, span) {
                self.ops.insert((op, ty), Some(i));
                self.op_log.push((op, ty));
            }
            return true;
        }
        if self.t.has_error(ty) {
            return true;
        }
        let known = self.ops.contains_key(&(op, ty));
        if known && !self.failed_ops.contains(&(op, ty)) {
            return true;
        }
        if self.t.has_vars(ty) {
            self.needs.push((op, ty, span));
            return true;
        }
        // Registered before looking inside, so that recursive types end.
        if !known {
            self.ops.insert((op, ty), None);
            if matches!(op, Op::Str | Op::Repr) && self.is_class(ty) {
                self.text_places.add(self.op_log.len(), self.d_of(ty));
            }
            self.op_log.push((op, ty));
        }
        // Something inside the type cannot do it, which was reported already.
        let mut inner_ok = true;
        let ok = match self.t.get(ty) {
            TyK::Int(_) | TyK::Float(_) | TyK::Bool => true,
            TyK::Str => {
                if op == Op::Repr {
                    if let Some(f) = self.prelude_fn("__repr_str") {
                        let i = self.instantiate(f, None, vec![], vec![STR], span);
                        self.ops.insert((op, ty), Some(i));
                    }
                }
                true
            }
            TyK::NoneT => op != Op::Lt,
            TyK::Unit => matches!(op, Op::Str | Op::Repr),
            TyK::Func(..) => matches!(op, Op::Str | Op::Repr | Op::Eq | Op::Hash),
            TyK::Ptr | TyK::JsVal | TyK::Named(..) => matches!(op, Op::Str | Op::Repr),
            TyK::Weak(c) => {
                let o = self.t.optional(c);
                inner_ok &= self.check_op(op, o, span);
                true
            }
            TyK::Optional(t) => {
                if op == Op::Lt {
                    false
                } else {
                    inner_ok &= self.check_op(op, t, span);
                    true
                }
            }
            TyK::Tuple(ts) => {
                let inner = if op == Op::Str { Op::Repr } else { op };
                for t in ts.iter() {
                    inner_ok &= self.check_op(inner, *t, span);
                    if op == Op::Lt {
                        inner_ok &= self.check_op(Op::Eq, *t, span);
                    }
                }
                true
            }
            TyK::List(_) | TyK::Dict(..) | TyK::Set(_) => match self.op_method(op, ty, span) {
                Some(i) => {
                    self.ops.insert((op, ty), Some(i));
                    true
                }
                None => false,
            },
            TyK::Nom(..) if self.is_lost(ty) => {
                self.lost_result(span);
                self.failed_ops.insert((op, ty));
                return false;
            }
            TyK::Nom(d, _) => match self.op_method(op, ty, span) {
                Some(i) => {
                    self.ops.insert((op, ty), Some(i));
                    if op == Op::Hash {
                        self.need(Op::Eq, ty, span);
                    }
                    if self.d.ty(d).kind == TypeKind::Class {
                        self.class_text(op, ty, span);
                    }
                    true
                }
                None => match self.d.ty(d).kind {
                    TypeKind::Class => {
                        self.class_text(op, ty, span);
                        if op == Op::Eq {
                            self.compares_identity(d, span);
                        }
                        // Objects without `__eq__` are equal only to themselves.
                        matches!(op, Op::Eq | Op::Str | Op::Repr) || (op == Op::Hash && self.find_method(ty, "__eq__", None).is_none_or(|m| self.is_implied(m.0)))
                    }
                    TypeKind::Struct if op != Op::Lt => {
                        let inner = if op == Op::Str { Op::Repr } else { op };
                        for (_, t) in self.fields(ty) {
                            inner_ok &= self.check_op(inner, t, span);
                        }
                        true
                    }
                    TypeKind::Enum if op != Op::Lt => {
                        let inner = if op == Op::Str { Op::Repr } else { op };
                        for t in self.payload_types(ty) {
                            inner_ok &= self.check_op(inner, t, span);
                        }
                        true
                    }
                    _ => false,
                },
            },
            TyK::Error | TyK::Never | TyK::Var(_) | TyK::Step(_) => true,
        };
        if !ok {
            let s = self.show(ty);
            let d = match op {
                Op::Hash => Diag::error(
                    span,
                    format!("`{s}` cannot be a dict key or set element"),
                    format!("`{s}` tidak bisa menjadi kunci dict atau elemen set"),
                )
                .help(
                    "keys must be numbers, bool, str, enums, tuples or structs of these; a class with `__eq__` also needs `__hash__`",
                    "kunci harus berupa angka, bool, str, enum, tuple atau struct dari itu; kelas yang punya `__eq__` juga perlu `__hash__`",
                ),
                Op::Lt => {
                    let d = Diag::error(
                        span,
                        format!("values of type `{s}` have no order"),
                        format!("nilai bertipe `{s}` tidak punya urutan"),
                    );
                    match self.t.get(ty) {
                        TyK::Nom(n, _) if self.is_complex(n) => d.help("compare `abs(z)` or `z.real`", "bandingkan `abs(z)` atau `z.real`"),
                        TyK::Nom(n, _) if self.is_std_mod(self.d.ty(n).module) => d,
                        TyK::Nom(..) => d.help("define `__lt__(self, other) -> bool`", "definisikan `__lt__(self, other) -> bool`"),
                        TyK::Set(_) => d.help("use `a.issubset(b)`", "pakai `a.issubset(b)`"),
                        TyK::Optional(_) => d.help(
                            "test for `none` first, or use `x ?? default` or `x!`",
                            "uji `none` (`kosong`) dulu, atau pakai `x ?? bawaan` atau `x!`",
                        ),
                        _ => d,
                    }
                }
                _ => Diag::error(
                    span,
                    format!("values of type `{s}` cannot be compared"),
                    format!("nilai bertipe `{s}` tidak bisa dibandingkan"),
                ),
            };
            self.diag(d);
        }
        let ok = ok && inner_ok;
        if !ok {
            self.failed_ops.insert((op, ty));
        }
        ok
    }

    /// `shape == other` where only subclasses of `Shape` define `__eq__`.
    fn compares_identity(&mut self, d: DeclId, span: Span) {
        let Some(c) = self.d.subclass_with(d, |t| t.methods.contains_key("__eq__")) else { return };
        let (name, sub) = (self.d.ty(d).name.clone(), self.d.ty(c).name.clone());
        self.diag(
            Diag::warning(
                span,
                format!("this asks whether both are the same object: `{name}` has no `__eq__`, only `{sub}` has"),
                format!("ini menguji apakah keduanya objek yang sama: `{name}` tidak punya `__eq__`, hanya `{sub}` yang punya"),
            )
            .help(format!("define `__eq__` in `{name}`"), format!("definisikan `__eq__` di `{name}`")),
        );
    }

    /// Text of a class instance depends on its dynamic class.
    fn class_text(&mut self, op: Op, ty: Ty, span: Span) {
        if !matches!(op, Op::Str | Op::Repr) {
            return;
        }
        for c in self.made_below(ty) {
            if self.t.shallow(c) != self.t.shallow(ty) && self.is_subtype(c, ty) {
                self.need(op, c, span);
            }
        }
    }

    pub fn is_subtype(&mut self, sub: Ty, base: Ty) -> bool {
        if self.is_unrelated(sub, base) {
            return false;
        }
        let base = self.t.zonk(base);
        let mut at = Some(self.t.zonk(sub));
        while let Some(c) = at {
            if c == base || self.real_type(c) == base {
                return true;
            }
            at = self.base_type(c);
            if let Some(c) = at {
                at = Some(self.t.zonk(c));
            }
        }
        false
    }

    /// The user's or the library's method behind an operation.
    fn op_method(&mut self, op: Op, ty: Ty, span: Span) -> Option<InstId> {
        let names: &[&str] = match op {
            Op::Eq => &["__eq__"],
            Op::Lt => &["__lt__"],
            Op::Hash => &["__hash__"],
            Op::Str => &["__str__", "__repr__"],
            Op::Repr => &["__repr__", "__str__"],
            Op::Del => &["__del__"],
        };
        for name in names {
            let Some((f, owner)) = self.find_method(ty, name, None) else { continue };
            let params = match op {
                Op::Eq | Op::Lt => {
                    let decl = self.d.func(f);
                    let (def, m): (&'a wear_syntax::ast::FuncDef, _) = (decl.def, decl.module);
                    let Some(p) = def.params.get(usize::from(decl.has_self())) else { continue };
                    match &p.ty {
                        Some(te) => {
                            let g = self.owner_generics(f, owner);
                            vec![self.lower_type_in(te, m, &g)]
                        }
                        None => vec![ty],
                    }
                }
                _ => vec![],
            };
            let i = self.instantiate_method(f, owner, params, span);
            let want = match op {
                Op::Eq | Op::Lt => BOOL,
                Op::Hash => INT,
                Op::Str | Op::Repr => STR,
                Op::Del => UNIT,
            };
            let ret = self.insts[i.ix()].ret;
            if !self.t.unify(ret, want) {
                let (r, w) = (self.show(ret), self.show(want));
                let at = self.d.func(f).def.name.span;
                self.err(at, format!("`{name}` must return `{w}`, not `{r}`"), format!("`{name}` harus mengembalikan `{w}`, bukan `{r}`"));
            }
            if op != Op::Del && self.is_class(ty) {
                self.virtual_call(ty, name, i);
            }
            return Some(i);
        }
        None
    }
}

/// Library functions whose result is a new list with the elements that they got.
pub(super) const NEW_LISTS: [&str; 4] = ["list", "sorted", "reversed", "filter"];

/// A list that a function of the library has just made, so nobody else can hold it.
fn is_new_list(c: &Checker, e: &TExpr) -> bool {
    match &e.kind {
        TK::Block(_, x) => is_new_list(c, x),
        TK::Builtin(b, _) => matches!(b, Builtin::ListCopy | Builtin::ListSlice | Builtin::ListConcat | Builtin::ListRepeat),
        TK::Call(i, _) => matches!(c.insts[i.ix()].kind, InstKind::Fn(f) if {
            let f = c.d.func(f);
            f.is_std && f.owner == FnOwner::None && NEW_LISTS.contains(&&**f.name())
        }),
        _ => false,
    }
}

/// `none` as a value of the type `to`. `await done()` is none too, but it has to run.
pub(super) fn none_as(e: TExpr, to: Ty) -> TExpr {
    let span = e.span;
    match e.kind {
        TK::Block(st, x) => block(st, none_as(*x, to)),
        _ if e.is_simple() || matches!(e.kind, TK::None) => TExpr::new(TK::None, to, span),
        _ => block(vec![TStmt { kind: TS::Expr(e), span }], TExpr::new(TK::None, to, span)),
    }
}

/// `()` or `[]`
fn is_bare(e: &TExpr) -> bool {
    match &e.kind {
        TK::ListLit(xs) | TK::TupleLit(xs) => xs.is_empty(),
        TK::StructLit(xs) => matches!(&xs[..], [x] if is_bare(x)),
        _ => false,
    }
}
