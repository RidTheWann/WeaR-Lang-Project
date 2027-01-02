//! Classes, structs and enums: field types, method lookup, instances of functions, virtual
//! methods, constructors, and the rules for `__init__`.

use super::*;
use crate::attr_hooks::{hook, SET};
use wear_syntax::ast::{Expr, ExprKind, TypeExpr, TypeExprKind};

/// Instances that one function may ask for while it is compiled itself, see `is_runaway`. One that is two levels down
/// counts twice, and so on. The programs of the tests stay below 25.
pub(super) const MOST_NESTED: u32 = 2000;

pub(super) const ENDLESS: &str = "would have to be compiled for endlessly many types";

impl<'a> Checker<'a> {
    // -------------------------------------------------------------- fields

    /// Position of the field table of a class or struct type, created on first use.
    fn nom(&mut self, ty: Ty) -> Option<(DeclId, usize)> {
        let TyK::Nom(d, args) = self.t.get(ty) else { return None };
        let args = self.t.zonk_all(&args);
        let mut found: Vec<usize> = vec![];
        for i in 0..self.noms[d.0 as usize].len() {
            let have = self.noms[d.0 as usize][i].args.clone();
            if self.t.zonk_all(&have) == args {
                found.push(i);
            }
        }
        if let Some(&first) = found.first() {
            // Two types that became equal later (`Stack()` and `Stack[int]`) share their fields.
            for &other in &found[1..] {
                for f in 0..self.noms[d.0 as usize][first].fields.len() {
                    let a = self.noms[d.0 as usize][first].fields[f].1;
                    let b = self.noms[d.0 as usize][other].fields[f].1;
                    if !self.t.unify(a, b) {
                        self.noms[d.0 as usize][other].fields[f].1 = a;
                        self.untied_field(d, f, a, b);
                    }
                }
            }
            return Some((d, first));
        }
        if self.t.oversized(ty) {
            let decl = self.d.ty(d);
            let (name, span) = (decl.name.clone(), decl.span);
            let fields = decl.fields.iter().map(|f| (f.name.clone(), ERROR)).collect();
            if !self.noms[d.0 as usize].iter().any(|n| n.endless) {
                self.diag(
                    Diag::error(
                        span,
                        format!("`{name}` {ENDLESS}"),
                        format!("`{name}` harus dikompilasi untuk tipe yang tidak ada habisnya"),
                    )
                    .help(
                        "a field or base class uses the type itself with larger and larger type arguments",
                        "sebuah field atau kelas dasar memakai tipe ini lagi dengan argumen tipe yang makin besar",
                    ),
                );
            }
            self.noms[d.0 as usize].push(Nom { args, fields, base: None, endless: true });
            self.nom_log.push(d);
            return Some((d, self.noms[d.0 as usize].len() - 1));
        }
        let module = self.d.ty(d).module;
        let env: Vec<(Name, Ty)> = self.d.ty(d).generics.iter().cloned().zip(args.iter().copied()).collect();
        let several = self.d.ty(d).direct.len() > 1;
        let base = match (self.d.ty(d).base, self.d.ty(d).base_decl) {
            (_, Some(b)) if several || self.d.ty(d).link.is_some() => Some(self.next_in_line(d, &args, b)),
            (Some(te), Some(_)) => Some(self.lower_type_in(te, module, &env)),
            _ => None,
        };
        let mut fields = match base {
            Some(b) => self.fields(b),
            None => vec![],
        };
        let mut defaults: Vec<(Name, Ty, &'a Expr)> = vec![];
        // A link has the fields of its class, whose types are the same.
        let shared = match self.d.ty(d).link {
            Some(l) => {
                let real = args[..self.d.ty(l.of).generics.len()].to_vec();
                let real = self.t.mk(TyK::Nom(l.of, real.into()));
                self.fields(real)
            }
            None => vec![],
        };
        let own = self.t.mk(TyK::Nom(d, args.clone().into()));
        let trace = self.trace_of(&[&self.show(own)], self.d.ty(d).span, Span::default());
        for i in 0..self.d.ty(d).fields.len() {
            let f = &self.d.ty(d).fields[i];
            let (name, te, default, at, late) = (f.name.clone(), f.ty, f.default, f.span, f.late);
            let ty = match te {
                _ if shared.iter().any(|f| f.0 == name) => shared.iter().find(|f| f.0 == name).map_or(ERROR, |f| f.1),
                Some(te) => {
                    let t = self.lower_type_in(te, module, &env);
                    if late { self.t.optional(t) } else { t }
                }
                None => {
                    let v = self.open_at((trace, at, i as u32));
                    if late {
                        let t = self.t.optional(v);
                        fields.push((name, t));
                        continue;
                    }
                    if let Some(e) = default {
                        defaults.push((name.clone(), v, e));
                    }
                    v
                }
            };
            fields.push((name, ty));
        }
        self.noms[d.0 as usize].push(Nom { args, fields, base, endless: false });
        self.nom_log.push(d);
        let index = self.noms[d.0 as usize].len() - 1;
        if several {
            self.same_fields(own);
        }
        if !defaults.is_empty() && !self.ctxs.is_empty() {
            // Only the type is wanted; the constructor checks the expression again.
            let errors = self.cxr().diags.len();
            self.in_module(module, env, |s| {
                for (name, v, e) in defaults {
                    let x = s.default_value(&name, e, |s| s.expr(e, None));
                    let t = if *s.t.kind_ref(x.ty) == TyK::NoneT {
                        let v = s.open(e.span, 0);
                        s.t.optional(v)
                    } else {
                        x.ty
                    };
                    if s.endless_defaults.contains(&e.span) || !s.t.has_error(t) && *s.t.kind_ref(t) != TyK::Unit {
                        s.share_literals(t);
                        s.t.unify(v, t);
                    }
                }
            });
            self.cx().diags.truncate(errors);
        }
        Some((d, index))
    }

    /// `class Box[T]` whose field `v` has nothing to do with `T`, used with several types.
    fn untied_field(&mut self, d: DeclId, field: usize, a: Ty, b: Ty) {
        let (a, b) = (self.show(a), self.show(b));
        let name = self.noms[d.0 as usize][0].fields[field].0.clone();
        let decl = self.d.ty(d);
        let (class, span, t) = (decl.name.clone(), decl.span, decl.generics[0].clone());
        self.diag(
            Diag::error(
                span,
                format!("the field `{name}` of `{class}` is `{a}` in one place and `{b}` in another, and nothing says that this is `{t}`"),
                format!("atribut `{name}` milik `{class}` bertipe `{a}` di satu tempat dan `{b}` di tempat lain, dan tidak ada yang menyebutnya `{t}`"),
            )
            .help(
                format!("use `{t}` for the parameter of `__init__` (`{name}: {t}`) or for the field (`self.{name}: list[{t}] = []`)"),
                format!("pakai `{t}` untuk parameter `__init__` (`{name}: {t}`) atau untuk atributnya (`self.{name}: list[{t}] = []`)"),
            ),
        );
    }

    /// Names and types of all fields, inherited ones first.
    pub fn fields(&mut self, ty: Ty) -> Vec<(Name, Ty)> {
        match self.nom(ty) {
            Some((d, i)) => self.noms[d.0 as usize][i].fields.clone(),
            None => vec![],
        }
    }

    /// Structs are stored in place, so one cannot be a part of itself.
    pub(super) fn check_value_cycles(&mut self) {
        for i in 0..self.d.types.len() {
            let d = DeclId(i as u32);
            if self.d.ty(d).kind != TypeKind::Struct {
                continue;
            }
            if self.d.ty(d).generics.is_empty() {
                let ty = self.t.mk(TyK::Nom(d, vec![].into()));
                self.nom(ty);
            }
            let Some(nom) = self.noms[i].first() else { continue };
            for f in 0..self.d.ty(d).fields.len() {
                let Some(&(_, ty)) = nom.fields.get(f) else { break };
                if !self.stores(ty, d, &mut vec![]) {
                    continue;
                }
                let (name, span) = (self.d.ty(d).name.clone(), self.d.ty(d).fields[f].span);
                self.diag(
                    Diag::error(
                        span,
                        format!("struct `{name}` cannot contain itself by value"),
                        format!("struktur `{name}` tidak bisa memuat dirinya sendiri sebagai nilai"),
                    )
                    .help(
                        format!("make `{name}` a class, or store a `list[{name}]`"),
                        format!("jadikan `{name}` kelas, atau simpan `list[{name}]`"),
                    ),
                );
                break;
            }
        }
    }

    fn stores(&self, ty: Ty, d: DeclId, seen: &mut Vec<DeclId>) -> bool {
        match self.t.get(ty) {
            TyK::Optional(t) => self.stores(t, d, seen),
            TyK::Tuple(ts) => ts.iter().any(|t| self.stores(*t, d, seen)),
            TyK::Nom(e, _) if self.d.ty(e).kind == TypeKind::Struct => {
                if e == d {
                    return true;
                }
                if seen.contains(&e) {
                    return false;
                }
                seen.push(e);
                let n = &self.noms[e.0 as usize];
                n.first().is_some_and(|n| n.fields.iter().any(|f| self.stores(f.1, d, seen)))
            }
            _ => false,
        }
    }

    pub fn field(&mut self, ty: Ty, name: &str) -> Option<(u32, Ty)> {
        let (d, i) = self.nom(ty)?;
        let fields = &self.noms[d.0 as usize][i].fields;
        fields.iter().position(|f| &*f.0 == name).map(|k| (k as u32, fields[k].1))
    }

    /// The declaration behind field number `index`, with the class that declares it.
    pub fn field_decl(&mut self, ty: Ty, index: u32) -> Option<(Ty, usize)> {
        let mut at = ty;
        loop {
            let base = self.base_type(at);
            let inherited = match base {
                Some(b) => self.fields(b).len(),
                None => 0,
            };
            if index as usize >= inherited {
                return Some((at, index as usize - inherited));
            }
            at = base?;
        }
    }

    pub fn base_type(&mut self, ty: Ty) -> Option<Ty> {
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return None };
        self.d.ty(d).base_decl?;
        let (d, i) = self.nom(ty)?;
        self.noms[d.0 as usize][i].base
    }

    /// Types of all payload fields of an enum.
    pub fn payload_types(&mut self, ty: Ty) -> Vec<Ty> {
        let &TyK::Nom(d, _) = self.t.kind_ref(ty) else { return vec![] };
        let n = self.d.ty(d).variants.len();
        (0..n).flat_map(|i| self.variant_fields(ty, i)).collect()
    }

    pub fn variant_fields(&mut self, ty: Ty, variant: usize) -> Vec<Ty> {
        let TyK::Nom(d, args) = self.t.get(ty) else { return vec![] };
        let decl = self.d.ty(d);
        let module = decl.module;
        let env: Vec<(Name, Ty)> = decl.generics.iter().cloned().zip(args.iter().copied()).collect();
        let fields: &'a [_] = &decl.variants[variant].fields;
        fields.iter().map(|(_, te)| self.lower_type_in(te, module, &env)).collect()
    }

    /// Runs `f` with names looked up at the top level of a module.
    pub fn in_module<R>(&mut self, module: ModId, generics: Vec<(Name, Ty)>, f: impl FnOnce(&mut Self) -> R) -> R {
        let is_std = self.is_std_mod(module);
        let ret = Ret { ty: UNIT, inferred: false, written: None, first: None, ended: None, gen: None, is_async: false, undecided: false };
        let lambda = self.cxr().env.frames.last().and_then(|f| f.lambda);
        let frame = Frame { scopes: vec![HashMap::default()], plain: Rc::default(), globals: HashSet::default(), lambda, ret };
        let env = Env { module, is_std, generics, self_ty: None, owner: None, frames: vec![frame] };
        let saved = std::mem::replace(&mut self.cx().env, env);
        let init = self.cx().init.take();
        let r = f(self);
        self.cx().env = saved;
        self.cx().init = init;
        r
    }

    // ------------------------------------------------------- method lookup

    /// Finds the method `name` for a receiver of type `ty`: own and inherited methods first, then
    /// `extend` blocks, the most specific first. `args`: number of arguments, for overloads.
    /// Returns the function and the type that owns it.
    pub fn find_method(&mut self, ty: Ty, name: &str, args: Option<usize>) -> Option<(FnId, Ty)> {
        let mut at = Some(ty);
        while let Some(t) = at {
            let &TyK::Nom(d, _) = self.t.kind_ref(t) else { break };
            if let Some(fs) = self.d.ty(d).methods.get(name) {
                return Some((self.pick(fs, args), self.visible(t)));
            }
            at = self.base_type(t);
        }
        if let Some(f) = self.implied_method(ty, name) {
            return Some(f);
        }
        let candidates = self.d.extend_methods.get(name)?.clone();
        let mut at = Some(ty);
        while let Some(t) = at {
            let link = t;
            let t = self.real_type(t);
            let mut best: Vec<(u32, FnId)> = vec![];
            for f in &candidates {
                let FnOwner::Extend(e) = self.d.func(*f).owner else { continue };
                let (te, m) = (self.d.extends[e.ix()].ty, self.d.extends[e.ix()].module);
                let mut env = vec![];
                if let Some(rank) = self.match_pattern(te, m, t, &mut env) {
                    best.push((rank, *f));
                }
            }
            if let Some(rank) = best.iter().map(|b| b.0).max() {
                // The most specific block that has an overload with this many arguments.
                let fits = |f: FnId| args.is_none_or(|n| (self.d.func(f).arity().0..=self.d.func(f).arity().1).contains(&n));
                let top: Vec<FnId> = best.iter().filter(|b| b.0 == rank).map(|b| b.1).collect();
                let f = top.iter().copied().find(|f| fits(*f)).or_else(|| {
                    best.iter().filter(|b| fits(b.1)).max_by_key(|b| b.0).map(|b| b.1)
                });
                return Some((f.unwrap_or(top[0]), t));
            }
            at = if matches!(self.t.kind_ref(t), TyK::Nom(..)) { self.base_type(link) } else { None };
        }
        None
    }

    /// A method that a class has because all its subclasses have it.
    pub fn implied_method(&mut self, ty: Ty, name: &str) -> Option<(FnId, Ty)> {
        let mut at = Some(ty);
        while let Some(t) = at {
            let &TyK::Nom(d, _) = self.t.kind_ref(t) else { break };
            if let Some(f) = self.d.ty(d).implied.get(name) {
                return Some((*f, self.visible(t)));
            }
            at = self.base_type(t);
        }
        None
    }

    /// Chooses an overload by the number of arguments.
    pub fn pick(&self, fs: &[FnId], args: Option<usize>) -> FnId {
        let Some(n) = args else { return fs[0] };
        // If none fits, the error names the count that comes closest.
        let off = |f: &&FnId| {
            let (lo, hi) = self.d.func(**f).arity();
            lo.saturating_sub(n).max(n.saturating_sub(hi))
        };
        fs.iter().min_by_key(off).copied().unwrap_or(fs[0])
    }

    /// In `extend list[T]`, `T` is a type parameter because no type has that name.
    fn is_type_name(&self, name: &str, m: ModId) -> bool {
        super::exprs::is_basic_type(name) || self.d.lookup(m, name).is_some_and(|e| e.ty.is_some() || e.alias.is_some())
    }

    /// Matches a type against the pattern of an `extend` block without fixing any unknown part of
    /// it. Returns how specific the match is.
    fn match_pattern(&mut self, te: &TypeExpr, m: ModId, ty: Ty, env: &mut Vec<(Name, Ty)>) -> Option<u32> {
        let all = |s: &mut Self, tes: &[TypeExpr], ts: &[Ty], env: &mut Vec<(Name, Ty)>| -> Option<u32> {
            if tes.len() != ts.len() {
                return None;
            }
            let mut rank = 1;
            for (te, t) in tes.iter().zip(ts) {
                rank += s.match_pattern(te, m, *t, env)?;
            }
            Some(rank)
        };
        match &te.kind {
            TypeExprKind::Name { path, args } => {
                let name = &path[0].name;
                if path.len() == 1 && args.is_empty() && !self.is_type_name(name, m) {
                    if let Some(old) = env.iter().find(|e| e.0 == *name).map(|e| e.1) {
                        return (self.t.zonk(old) == self.t.zonk(ty)).then_some(0);
                    }
                    env.push((name.clone(), ty));
                    return Some(0);
                }
                let own = self.d.lookup_path(m, path).filter(|e| e.ty.is_some() || e.alias.is_some());
                match self.t.get(ty) {
                    TyK::List(a) if own.is_none() && matches!(&**name, "list" | "daftar") => {
                        if args.is_empty() { Some(1) } else { all(self, args, &[a], env) }
                    }
                    TyK::Set(a) if own.is_none() && matches!(&**name, "set" | "himpunan") => {
                        if args.is_empty() { Some(1) } else { all(self, args, &[a], env) }
                    }
                    TyK::Dict(k, v) if own.is_none() && matches!(&**name, "dict" | "kamus") => {
                        if args.is_empty() { Some(1) } else { all(self, args, &[k, v], env) }
                    }
                    TyK::Nom(d, ts) if own.as_ref().is_some_and(|e| e.ty == Some(d)) => {
                        if args.is_empty() { Some(1) } else { all(self, args, &ts, env) }
                    }
                    k => {
                        // Leaf types. Only an undecided literal may be fixed here.
                        let want = match (&own, &**name) {
                            (Some(_), _) => self.lower_type_in(te, m, &[]),
                            (None, "list" | "daftar" | "set" | "himpunan" | "dict" | "kamus" | "tuple") => return None,
                            _ => self.lower_type_in(te, m, &[]),
                        };
                        let have = if self.t.open_lit(ty) {
                            if !matches!(self.t.kind_ref(want), TyK::Int(_) | TyK::Float(_)) {
                                return None;
                            }
                            self.concrete(ty)
                        } else if matches!(k, TyK::Var(_)) {
                            return None;
                        } else {
                            self.t.zonk(ty)
                        };
                        (self.t.zonk(want) == have).then_some(1)
                    }
                }
            }
            TypeExprKind::Optional(t) => match self.t.get(ty) {
                TyK::Optional(a) => all(self, std::slice::from_ref(&**t), &[a], env),
                _ => None,
            },
            TypeExprKind::Tuple(ts) => match self.t.get(ty) {
                TyK::Tuple(a) => all(self, ts, &a, env),
                _ => None,
            },
            TypeExprKind::Func { params, ret } => match self.t.get(ty) {
                TyK::Func(ps, r) => {
                    let rank = all(self, params, &ps, env)?;
                    match ret {
                        Some(te) => Some(rank + self.match_pattern(te, m, r, env)?),
                        None => (*self.t.kind_ref(r) == TyK::Unit).then_some(rank),
                    }
                }
                _ => None,
            },
            TypeExprKind::Weak(_) => None,
        }
    }

    /// Type parameters that the owner of a method brings into its scope.
    pub fn owner_generics(&mut self, f: FnId, owner: Ty) -> Vec<(Name, Ty)> {
        let mut env = self.type_params(f, owner);
        // `cls` stands for the class, unless the call names a subclass.
        env.extend(self.d.func(f).def.cls.as_ref().map(|c| (c.name.clone(), owner)));
        env
    }

    fn type_params(&mut self, f: FnId, owner: Ty) -> Vec<(Name, Ty)> {
        match self.d.func(f).owner {
            FnOwner::None => vec![],
            FnOwner::Type(d) => match self.in_line(owner, d).map(|t| self.t.get(t)) {
                Some(TyK::Nom(_, args)) => self.d.ty(d).generics.iter().cloned().zip(args.iter().copied()).collect(),
                _ => vec![],
            },
            FnOwner::Extend(e) => {
                let (te, m) = (self.d.extends[e.ix()].ty, self.d.extends[e.ix()].module);
                let mut env = vec![];
                self.match_pattern(te, m, owner, &mut env);
                env
            }
        }
    }

    // ----------------------------------------------------------- instances

    /// All parameters and the owner are free of type parameters and annotated.
    pub fn is_annotated(&self, f: FnId) -> bool {
        let d = self.d.func(f);
        let owner_ok = match d.owner {
            FnOwner::None => true,
            FnOwner::Type(t) => self.d.ty(t).generics.is_empty(),
            FnOwner::Extend(_) => d.is_static || self.extend_is_concrete(f),
        };
        // `-> Callable[..., int]` of a decorator does not say enough.
        let open = |t: &TypeExpr| matches!(&t.kind, TypeExprKind::Name { path, .. } if crate::decorate::is_open(path));
        owner_ok
            && d.def.generics.is_empty()
            && !d.def.ret.as_ref().is_some_and(open)
            && !crate::decorate::returns_open(&d.def.body)
            && d.params().iter().all(|p| p.ty.as_ref().is_some_and(|t| self.is_complete(t, d.module)))
    }

    fn extend_is_concrete(&self, f: FnId) -> bool {
        match self.d.func(f).owner {
            FnOwner::Extend(e) => {
                let x = &self.d.extends[e.ix()];
                self.is_complete(x.ty, x.module) && self.names_known(x.ty, x.module)
            }
            _ => true,
        }
    }

    fn names_known(&self, te: &TypeExpr, m: ModId) -> bool {
        match &te.kind {
            TypeExprKind::Name { path, args } => {
                (path.len() > 1 || self.is_type_name(&path[0].name, m)) && args.iter().all(|a| self.names_known(a, m))
            }
            TypeExprKind::Optional(t) | TypeExprKind::Weak(t) => self.names_known(t, m),
            TypeExprKind::Tuple(ts) => ts.iter().all(|t| self.names_known(t, m)),
            TypeExprKind::Func { params, ret } => {
                params.iter().all(|t| self.names_known(t, m)) && ret.as_ref().is_none_or(|t| self.names_known(t, m))
            }
        }
    }

    /// A bare `list` or `Stack` leaves the element type open.
    fn is_complete(&self, te: &TypeExpr, m: ModId) -> bool {
        match &te.kind {
            TypeExprKind::Name { path, args } if args.is_empty() => {
                let n = &*path[path.len() - 1].name;
                if crate::decorate::is_open(path) {
                    return false;
                }
                match self.d.lookup_path(m, path).and_then(|e| e.ty) {
                    Some(d) => self.d.ty(d).generics.is_empty(),
                    None => !matches!(n, "list" | "daftar" | "set" | "himpunan" | "dict" | "kamus"),
                }
            }
            TypeExprKind::Name { args, .. } => args.iter().all(|a| self.is_complete(a, m)),
            TypeExprKind::Optional(t) | TypeExprKind::Weak(t) => self.is_complete(t, m),
            TypeExprKind::Tuple(ts) => ts.iter().all(|t| self.is_complete(t, m)),
            TypeExprKind::Func { params, ret } => {
                params.iter().all(|t| self.is_complete(t, m)) && ret.as_ref().is_none_or(|t| self.is_complete(t, m))
            }
        }
    }

    /// A base method without a result that some subclass overrides with one that returns a value:
    /// its return type is the one of the overrides.
    pub fn is_abstract(&self, f: FnId) -> bool {
        let d = self.d.func(f);
        let FnOwner::Type(owner) = d.owner else { return false };
        if self.gives_none.contains(&d.def.name.span) || d.def.ret.is_some() || self.d.ty(owner).kind != TypeKind::Class || d.def.body.returns_value() || d.def.body.yields() {
            return false;
        }
        let mut todo = self.d.ty(owner).children.clone();
        while let Some(c) = todo.pop() {
            let own = self.d.ty(c);
            let implied = own.implied.get(&d.key());
            let beside = self.beside(c, &d.key());
            for g in own.methods.get(&d.key()).into_iter().flatten().chain(implied).chain(&beside) {
                let g = self.d.func(*g).def;
                let annotated = g.ret.as_ref().is_some_and(|r| !matches!(&r.kind, TypeExprKind::Name { path, .. } if matches!(&*path[0].name, "none" | "void")));
                if annotated || g.body.returns_value() || g.body.yields() {
                    return true;
                }
            }
            todo.extend(self.d.ty(c).children.iter().copied());
        }
        false
    }

    fn overrides(&self, f: FnId) -> bool {
        let d = self.d.func(f);
        let FnOwner::Type(owner) = d.owner else { return false };
        !d.is_std && self.d.ty(owner).base_decl.is_some_and(|b| self.d.find_method(b, &d.key()).is_some_and(|(_, fs)| fs.iter().any(|g| !self.d.func(*g).is_std && self.is_abstract(*g))))
    }

    /// An object whose method is `def on_hit(self): pass` really gets this call, not only one of a subclass with a
    /// result: the result is none then.
    pub(super) fn runs_empty(&mut self, f: FnId) {
        let d = self.d.func(f);
        if d.is_std || self.strict || !is_empty(d.def) || !self.is_abstract(f) || self.pass > super::widen::MAX_PASSES {
            return;
        }
        let at = d.def.name.span;
        self.gives_none.insert(at);
        self.start_again = true;
    }

    /// The method that `class D(A, B)` has from `B`, for the `A` in the line of `D`.
    fn beside(&self, link: DeclId, name: &str) -> Option<FnId> {
        let t = self.d.ty(link);
        t.link.and_then(|_| self.d.find_method(t.base_decl?, name)).map(|m| m.1[0])
    }

    pub fn instantiate_method(&mut self, f: FnId, owner: Ty, params: Vec<Ty>, at: Span) -> InstId {
        let env = self.owner_generics(f, owner);
        let mut ps = vec![];
        if self.d.func(f).has_self() {
            ps.push(owner);
        }
        ps.extend(params);
        self.instantiate(f, Some(owner), env, ps, at)
    }

    /// The instance of a function for these parameter types (`self` included), checked if it is new.
    pub fn instantiate(
        &mut self,
        f: FnId,
        self_ty: Option<Ty>,
        generics: Vec<(Name, Ty)>,
        params: Vec<Ty>,
        at: Span,
    ) -> InstId {
        // Closures among the arguments may still be waiting for types that are known by now.
        if !self.pending.is_empty() {
            self.force_lambdas();
        }
        let mut self_ty = self_ty.map(|t| self.settle(t));
        let mut generics: Vec<(Name, Ty)> = generics.into_iter().map(|(n, t)| (n, self.settle(t))).collect();
        let mut params: Vec<Ty> = params.into_iter().map(|t| self.settle(t)).collect();
        self.recursive_types(f, &mut self_ty, &mut generics, &mut params);
        let key = InstKey { func: Some(f), init: None, self_ty, generics: generics.iter().map(|g| g.1).collect(), params: params.clone() };
        if let Some(&i) = self.keys.get(&key) {
            return i;
        }
        let decl = self.d.func(f);
        let (def, module, is_std, has_self) = (decl.def, decl.module, decl.is_std, decl.has_self());
        let mut env = decl.nested.as_ref().map(|n| n.generics.clone()).unwrap_or_default();
        env.extend(generics);
        let annotated = self.is_annotated(f);
        let method_params = &params[usize::from(has_self)..];
        // `f.raw` and other names made by `decorate.rs` are shown as `f`.
        let test = crate::test_blocks::shown(&def.name.name);
        let own_name = test.as_deref().unwrap_or_else(|| def.name.name.split(['.', '@', '~']).next().unwrap_or_default());
        let base_name = match self_ty {
            Some(t) if decl.owner != FnOwner::None => [&self.show(t), ".", own_name].concat(),
            _ => own_name.to_string(),
        };
        let generic = (!annotated && (!method_params.is_empty() || !env.is_empty())) || def.cls.is_some();
        // The steps of a generator, see `sends.rs`, get one thing more than the program writes.
        let shown = || self.t.show_all(&method_params[usize::from(def.name.name.contains('~') && !method_params.is_empty())..]);
        // `Proxy.__getattr__ size`; the name of a type may have a space, too.
        let (generic, name) = match base_name.rsplit_once(' ').filter(|_| own_name.contains(' ') && test.is_none()) {
            Some((f, attr)) => (true, crate::attr_hooks::show(f, attr, &shown())),
            None if generic => (true, [&base_name, "(", &shown(), ")"].concat()),
            None => (false, base_name),
        };
        let is_struct_init = has_self && &*def.name.name == "__init__" && self_ty.is_some_and(|t| !self.is_class(t));
        let yields = def.body.yields() && !is_struct_init;
        let returns = yields || def.body.returns_value();
        let trace = self.trace_of_func(&name, &env, def, at);
        let (ret, ret_inferred) = if is_struct_init {
            (params[0], false)
        } else if yields {
            (self.generator_ret(def, module, &env, (trace, def.name.span, 0)), def.ret.is_none())
        } else {
            let (ret, inferred) = match &def.ret {
                Some(te) => (self.written_ret(te, module, &env), false),
                None if scan::returns_none(&def.body) => {
                    let v = self.open_at((trace, def.name.span, 0));
                    (self.t.optional(v), true)
                }
                None if self.copies_objects(f, &params) => (self.t.fresh(), true),
                None if returns || self.is_abstract(f) => (self.open_at((trace, def.name.span, 0)), true),
                None if self.gives_none.contains(&def.name.span) => {
                    let v = self.open_at((trace, def.name.span, 0));
                    // `def area(self): raise NotImplementedError("todo")` has the result of the methods it overrides.
                    (if only_raises(def) { v } else { self.t.optional(v) }, true)
                }
                // `class Done(State): def next(self, event): raise RuntimeError("finished")`, where the others give a state.
                None if only_raises(def) && self.overrides(f) => (self.open_at((trace, def.name.span, 0)), true),
                None => (UNIT, true),
            };
            (if def.is_async { self.coro_type(ret) } else { ret }, inferred)
        };
        let parent = self.ctxs.get(self.cur).map(|c| c.inst);
        let id = self.new_inst(Inst {
            kind: InstKind::Fn(f),
            key: Some(Rc::new(key)),
            name: name.clone(),
            generics: env,
            self_ty,
            params: params.clone(),
            ret,
            ret_inferred,
            state: InstState::Queued,
            body: None,
            diags: vec![],
            at,
            trace,
            parent,
            generic,
            never_returns: false,
            only_raises: false,
            leaks_self: false,
            unset: vec![],
            idle: false,
            wider: vec![],
        });
        if params.iter().any(|p| self.t.oversized(*p)) {
            self.report_runaway(&def.name.name, at, None);
            self.insts[id.ix()].state = InstState::Done;
            self.insts[id.ix()].ret = ERROR;
            return id;
        }
        if self.is_runaway(id) {
            let help = self.runaway_help(def, &params);
            self.report_runaway(&def.name.name, at, help);
            self.insts[id.ix()].state = InstState::Done;
            self.insts[id.ix()].ret = ERROR;
            return id;
        }
        // Library functions with complete signatures reveal nothing new to their callers.
        let typed = def.params[usize::from(has_self)..].iter().all(|p| p.ty.is_some());
        let later = is_std && typed && (def.ret.is_some() || !returns) && !self.is_abstract(f);
        self.schedule(id, later);
        id
    }

    /// `self.kids = list(rows)`: the copy is a list of rows, also where the field holds widgets of all kinds.
    fn copies_objects(&mut self, f: FnId, params: &[Ty]) -> bool {
        let decl = self.d.func(f);
        if !decl.is_std || decl.owner != FnOwner::None || !super::infer::NEW_LISTS.contains(&&**decl.name()) {
            return false;
        }
        params.iter().any(|p| matches!(self.t.kind_ref(*p), &TyK::List(t) if self.is_class(t)))
    }

    /// What is not known yet about a recursive call, such as the type of `[]`, of the parameters of a lambda or
    /// of a type parameter, is as in the instance that is being compiled. Else every call would ask for one
    /// more instance, without an end.
    fn recursive_types(&mut self, f: FnId, self_ty: &mut Option<Ty>, generics: &mut [(Name, Ty)], params: &mut [Ty]) {
        if !self_ty.iter().chain(params.iter()).chain(generics.iter().map(|g| &g.1)).any(|t| self.t.has_vars(*t)) {
            return;
        }
        // In `map(lambda r: map(lambda v: v * 10, r), m)` the inner call is not made by the library function that runs the lambda.
        let first = self.ctxs.get(self.cur).map(|c| c.inst);
        let outer = std::iter::successors(first, |i| self.insts[i.ix()].parent).map(|i| &self.insts[i.ix()]);
        let outer = outer.filter(|i| matches!(i.kind, InstKind::Fn(g) if g == f) && i.params.len() == params.len());
        let outer: Vec<_> = outer.map(|i| (i.self_ty, i.params.clone(), i.key.as_ref().map_or(vec![], |k| k.generics.clone()))).collect();
        // The first `Stack().copy()` inside `copy` may be about a stack of something else.
        let other = |s: &mut Self, own: Option<Ty>, t: Option<Ty>| own.zip(t).is_some_and(|(own, t)| s.t.has_vars(t) && s.t.unify(t, own));
        let deep = outer.len() > 1;
        for (own_self, own_params, own_generics) in outer {
            if own_self != *self_ty && !(deep && other(self, own_self, *self_ty)) {
                continue;
            }
            *self_ty = own_self;
            let pairs = params.iter_mut().zip(own_params).chain(generics.iter_mut().map(|g| &mut g.1).zip(own_generics));
            for (t, own) in pairs {
                self.recursive_type(t, own);
            }
            return;
        }
    }

    fn recursive_type(&mut self, t: &mut Ty, own: Ty) {
        // With the types of its parameters a lambda tells what it returns itself: it may be something else.
        if let (TyK::Func(params, _), TyK::Func(own_params, _)) = (self.t.get(*t), self.t.get(own)) {
            if self.t.has_vars(*t) && params.len() == own_params.len() {
                params.iter().zip(own_params.iter()).for_each(|(p, own)| _ = self.t.unify(*p, *own));
                self.force_lambdas();
                *t = self.t.zonk(*t);
            }
        }
        if self.t.has_vars(*t) {
            *t = if self.t.unify(*t, own) { own } else { self.settle(*t) };
        }
    }

    /// The instance is one of too many that a function or a constructor asks for while it is being compiled
    /// itself. Programs that end need a handful of them.
    fn is_runaway(&mut self, id: InstId) -> bool {
        let Some(key) = self.source_of(id) else { return false };
        let depth = self.ctxs.iter().filter(|c| self.source_of(c.inst).as_ref() == Some(&key)).count() as u32;
        if depth == 0 {
            return false;
        }
        let n = self.nested.entry(key).or_default();
        *n += depth;
        *n >= MOST_NESTED
    }

    /// The function or class behind an instance. Its number may change when the code around it is checked again.
    fn source_of(&self, id: InstId) -> Option<(Name, Span, bool)> {
        match self.insts[id.ix()].kind {
            InstKind::Fn(f) => Some(&self.d.func(f).def.name).map(|n| (n.name.clone(), n.span, false)),
            InstKind::Ctor { class, .. } => match self.t.kind_ref(class) {
                TyK::Nom(d, _) => Some((self.d.ty(*d).name.clone(), self.d.ty(*d).span, true)),
                _ => None,
            },
            InstKind::Module(_) => None,
        }
    }

    fn report_runaway(&mut self, name: &str, at: Span, help: Option<(String, String)>) {
        let d = Diag::error(
            at,
            format!("`{name}` {ENDLESS}"),
            format!("`{name}` harus dikompilasi untuk tipe yang tidak ada habisnya"),
        );
        self.diag(match help {
            Some((en, id)) => d.help(en, id),
            None => d,
        });
    }

    /// How to tell the types of a function that calls itself with ever new ones.
    fn runaway_help(&self, def: &ast::FuncDef, types: &[Ty]) -> Option<(String, String)> {
        let open: Vec<_> = def.params.iter().zip(types).filter(|(p, _)| p.ty.is_none() && &*p.name.name != "self").collect();
        let Some((p, t)) = open.iter().find(|(_, t)| self.t.has_vars(**t)).or(open.first()) else {
            let g = def.generics.first()?;
            let call = format!("{}[int]", def.name.name);
            return Some((format!("say what `{}` is in the call inside it, for example `{call}`", g.name), format!("sebutkan `{}` di pemanggilan di dalamnya, misalnya `{call}`", g.name)));
        };
        let example = match self.t.get(**t) {
            TyK::Func(ps, _) => format!("fn({}) -> int", vec!["int"; ps.len()].join(", ")),
            TyK::List(_) => "list[int]".to_string(),
            TyK::Dict(..) => "dict[str, int]".to_string(),
            _ => "int".to_string(),
        };
        let n = &p.name.name;
        Some((
            format!("`{}` calls itself, each time with other types; write the type of `{n}`, for example `{n}: {example}`", def.name.name),
            format!("`{}` memanggil dirinya sendiri, setiap kali dengan tipe lain; tulis tipe `{n}`, misalnya `{n}: {example}`", def.name.name),
        ))
    }

    // -------------------------------------------------------- virtual calls

    /// Declares that `method` is called on objects whose static class is `class`.
    pub fn virtual_call(&mut self, class: Ty, method: &str, inst: InstId) {
        let &TyK::Nom(d, _) = self.t.kind_ref(class) else { return };
        if self.d.ty(d).children.is_empty() {
            if let InstKind::Fn(f) = self.insts[inst.ix()].kind {
                self.runs_empty(f);
            }
            return;
        }
        let class = self.t.zonk(class);
        if !self.virt_known.insert((inst, class)) {
            return;
        }
        let req = VirtReq { class, method: method.into(), inst };
        self.virt_places.add(self.virt.len(), Some(d).filter(|_| self.t.is_plain(class)));
        self.virt.push(req.clone());
        // Annotated overrides tell the return type even before an object exists.
        let ret = self.insts[inst.ix()].ret;
        if self.t.open_var(ret).is_some() {
            if let Some(t) = self.annotated_override(d, method) {
                self.t.unify(ret, t);
            }
        }
        for c in self.made_below(class) {
            self.match_virtual(&req, c);
        }
    }

    fn annotated_override(&mut self, d: DeclId, method: &str) -> Option<Ty> {
        let mut todo = self.d.ty(d).children.clone();
        while let Some(c) = todo.pop() {
            if let Some(f) = self.d.own_method(c, method).or_else(|| self.beside(c, method)) {
                let (module, ret) = (self.d.func(f).module, &self.d.func(f).def.ret);
                let plain = matches!(self.d.func(f).owner, FnOwner::Type(t) if self.d.ty(t).generics.is_empty());
                if let (Some(te), true) = (ret, plain) {
                    return Some(self.lower_ret_in(te, module, &[]));
                }
            }
            todo.extend(self.d.ty(c).children.iter().copied());
        }
        None
    }

    fn match_virtual(&mut self, req: &VirtReq, class: Ty) {
        let base = self.t.zonk(req.class);
        if !self.is_subtype(class, base) {
            return;
        }
        let InstKind::Fn(base_fn) = self.insts[req.inst.ix()].kind else { return };
        let arity = self.d.func(base_fn).params().len();
        let Some((f, owner)) = self.find_method(class, &req.method, Some(arity)) else { return };
        self.runs_empty(f);
        if f == base_fn {
            return;
        }
        let params: Vec<Ty> = self.insts[req.inst.ix()].params[1..].to_vec();
        if self.d.func(f).params().len() != params.len() || self.d.func(f).is_static {
            return; // reported by check_overrides
        }
        let at = self.insts[req.inst.ix()].at;
        // Annotated parameters must agree.
        let env = self.owner_generics(f, owner);
        let (module, def) = (self.d.func(f).module, self.d.func(f).def);
        // The `__eq__` of a data class tests the class of the other object first.
        let any = def.span == def.name.span && &*def.name.name == "__eq__";
        for (i, (p, want)) in def.params[1..].iter().zip(&params).enumerate() {
            if let Some(te) = p.ty.as_ref().filter(|_| !any) {
                let t = self.lower_type_in(te, module, &env);
                self.keeps_default(*want, t, Some(te));
                self.keeps_default(t, *want, self.d.func(base_fn).def.params[i + 1].ty.as_ref());
                if !self.t.unify(t, *want) {
                    let (t, w) = (self.show(t), self.show(*want));
                    let base = self.d.func(base_fn).def.name.span;
                    self.diag(
                        Diag::error(
                            p.name.span,
                            format!("parameter `{}` is `{t}` here but `{w}` in the overridden method", p.name.name),
                            format!("parameter `{}` bertipe `{t}` di sini tetapi `{w}` di metode yang ditimpa", p.name.name),
                        )
                        .note(base, "the overridden method", "metode yang ditimpa"),
                    );
                    return;
                }
            }
        }
        let i = self.instantiate_method(f, owner, params, at);
        let (r0, r1) = (self.insts[req.inst.ix()].ret, self.insts[i.ix()].ret);
        self.keeps_default(r1, r0, self.d.func(base_fn).def.ret.as_ref());
        self.keeps_default(r0, r1, def.ret.as_ref());
        if self.t.has_error(r0) || self.t.has_error(r1) || self.upcast_ret(r1, r0) || self.widen_results(req.inst, i) {
            return;
        }
        // One of them has no `return`: the result may be none.
        for (r, other, g) in [(r1, r0, f), (r0, r1, base_fn)] {
            let g = self.d.func(g);
            let silent = !self.strict && !g.is_std && g.def.ret.is_none() && self.pass <= super::widen::MAX_PASSES;
            if silent && *self.t.kind_ref(r) == TyK::Unit && *self.t.kind_ref(other) != TyK::Unit && self.gives_none.insert(g.def.name.span) {
                self.start_again = true;
                return;
            }
        }
        let (s0, s1) = (self.show(r0), self.show(r1));
        let (n0, n1) = (self.insts[req.inst.ix()].name.clone(), self.insts[i.ix()].name.clone());
        let base = self.d.func(base_fn).def.name.span;
        self.diag(
            Diag::error(
                def.name.span,
                format!("`{n1}` returns `{s1}`, but `{n0}`, which it overrides, returns `{s0}`"),
                format!("`{n1}` mengembalikan `{s1}`, tetapi `{n0}` yang ditimpanya mengembalikan `{s0}`"),
            )
            .note(base, "the overridden method", "metode yang ditimpa"),
        );
    }

    /// An override may return the same type or a subclass.
    pub(super) fn upcast_ret(&mut self, sub: Ty, base: Ty) -> bool {
        let (sub, base) = (self.concrete(sub), self.concrete(base));
        match (self.t.get(sub), self.t.get(base)) {
            (TyK::Nom(..), TyK::Nom(..)) if self.is_class(sub) && self.is_class(base) => self.upcast_path(sub, base).is_some(),
            (TyK::Optional(a), TyK::Optional(b)) if self.is_class(a) && self.is_class(b) => self.upcast_path(a, b).is_some(),
            _ => self.t.unify(sub, base),
        }
    }

    /// Objects of this class exist, so its overrides can be reached.
    pub fn mark_constructed(&mut self, class: Ty, at: Span) {
        let class = self.settle(class);
        if self.constructed.contains(class, &mut self.t) {
            return;
        }
        let (of, line) = (self.d_of(class), self.line_of(class));
        self.constructed.push(class, line.as_deref(), &self.t);
        if of.is_some_and(|d| self.unmade.remove(&d)) {
            // Tests may have relied on it.
            self.start_again = true;
        }
        if let Some(d) = of.filter(|d| self.left_out.remove(d)) {
            self.start_again |= self.made_before.insert(d);
        }
        let meets = |places: &made::Places| line.as_ref().map_or_else(|| places.all(), |l| places.find(l));
        let (mut requests, mut known) = (meets(&self.virt_places), self.virt.len());
        while !requests.is_empty() {
            for i in requests {
                let req = self.virt[i].clone();
                self.match_virtual(&req, class);
            }
            // Those that came meanwhile.
            requests = (known..self.virt.len()).collect();
            known = self.virt.len();
        }
        let texts: Vec<(Op, Ty)> = meets(&self.text_places).into_iter().map(|i| self.op_log[i]).collect();
        for (op, base) in texts {
            if base != class && self.is_subtype(class, base) {
                self.need(op, class, at);
            }
        }
        self.need(Op::Del, class, at);
    }

    /// The declarations of everything that the class is a subtype of. None where type arguments are in play: then only
    /// `is_subtype` knows it, which looks at the types.
    pub(super) fn line_of(&self, class: Ty) -> Option<Vec<DeclId>> {
        let &TyK::Nom(first, _) = self.t.kind_ref(class) else { return None };
        let (mut line, mut at) = (vec![], first);
        loop {
            line.push(at);
            line.extend(Some(self.d.real(at)).filter(|real| *real != at));
            let t = self.d.ty(at);
            match t.base_decl {
                Some(next) if t.generics.is_empty() => at = next,
                Some(_) => return None,
                None => break,
            }
        }
        let known = at == first || !self.noms[first.0 as usize].is_empty();
        (known && self.t.is_plain(class)).then_some(line)
    }

    /// The program has nowhere made an object of this class.
    pub fn unused_class(&mut self, class: Ty) -> bool {
        let class = self.t.zonk(class);
        !self.constructed.contains(class, &mut self.t)
    }

    /// The declarations alone tell that `sub` is no subtype of `base`, as for nearly all pairs of classes in a program.
    /// Where type arguments are in play, `is_subtype` has to look at the types.
    pub(super) fn is_unrelated(&self, sub: Ty, base: Ty) -> bool {
        let (TyK::Nom(first, _), TyK::Nom(b, _)) = (self.t.kind_ref(sub), self.t.kind_ref(base)) else { return false };
        let mut at = *first;
        loop {
            if at == *b || self.d.real(at) == *b {
                return false;
            }
            let t = self.d.ty(at);
            match t.base_decl {
                Some(next) if t.generics.is_empty() => at = next,
                Some(_) => return false,
                None => return self.t.is_plain(base) && (at == *first || !self.noms[first.0 as usize].is_empty()),
            }
        }
    }

    /// The classes with objects that may be below this one.
    pub(super) fn made_below(&self, base: Ty) -> Vec<Ty> {
        match self.d_of(base).filter(|_| self.t.is_plain(base)) {
            Some(d) => self.constructed.below(d),
            None => self.constructed.all().to_vec(),
        }
    }

    /// Static checks of overriding methods.
    pub(super) fn check_overrides(&mut self) {
        for i in 0..self.d.types.len() {
            let Some(base) = self.d.types[i].base_decl else { continue };
            for f in self.d.types[i].method_list.clone() {
                let decl = self.d.func(f);
                let name = decl.key();
                if matches!(&*name, "__init__" | "__del__") || decl.def.cls.is_some() {
                    continue;
                }
                let Some((_, olds)) = self.d.find_method(base, &name) else { continue };
                if let Some(link) = self.d.types[i].link {
                    self.check_both(link.class, f, olds[0]);
                    continue;
                }
                if self.d.func(olds[0]).marks.getter != decl.marks.getter {
                    let n = &decl.def.name;
                    let (en, id) = if decl.marks.getter {
                        ("is a property here but a method in the base class", "adalah properti di sini tetapi metode di kelas induk")
                    } else {
                        ("is a method here but a property in the base class", "adalah metode di sini tetapi properti di kelas induk")
                    };
                    let d = Diag::error(n.span, format!("`{}` {en}", n.name), format!("`{}` {id}", n.name))
                        .note(self.d.func(olds[0]).def.name.span, "defined here", "didefinisikan di sini");
                    self.diags.push(d);
                    continue;
                }
                if olds.iter().any(|o| self.d.func(*o).params().len() == decl.params().len() && self.d.func(*o).is_static == decl.is_static) {
                    continue;
                }
                let old = self.d.func(olds[0]);
                let name = decl.name();
                // Calls ask for the class of the object, see `by_class.rs`. The library and operators call it as it was.
                let more = decl.params().len() > old.params().len() && decl.arity().0 <= old.arity().0 && decl.is_static == old.is_static;
                if !(name.starts_with("__") && name.ends_with("__")) && (more || !old.is_std) {
                    continue;
                }
                let d = Diag::error(
                    decl.def.name.span,
                    format!("`{name}` must have the same parameters as the method it overrides"),
                    format!("`{name}` harus punya parameter yang sama dengan metode yang ditimpanya"),
                )
                .note(old.def.name.span, "the overridden method", "metode yang ditimpa");
                self.diags.push(d);
            }
        }
    }

    /// `class` gets a method from two of its base classes, and `old` can be called on its objects, too.
    fn check_both(&mut self, class: DeclId, new: FnId, old: FnId) {
        let shape = |s: &Self, f: FnId| {
            let f = s.d.func(f);
            (f.params().len(), f.is_static, f.marks.getter)
        };
        let owner = |s: &Self, f: FnId| match s.d.func(f).owner {
            FnOwner::Type(d) => Some(s.d.ty(d).name.clone()),
            _ => None,
        };
        if shape(self, new) == shape(self, old) {
            return;
        }
        let (Some(a), Some(b)) = (owner(self, new), owner(self, old)) else { return };
        // The class says itself what the method is.
        let (name, key) = (self.d.func(new).name().clone(), self.d.func(new).key());
        if self.d.ty(class).methods.contains_key(&key) {
            return;
        }
        let t = self.d.ty(class);
        let d = Diag::error(
            t.span,
            format!("`{}` gets two methods `{name}` that are called differently, from `{a}` and from `{b}`", t.name),
            format!("`{}` mendapat dua metode `{name}` yang dipanggil dengan cara berbeda, dari `{a}` dan dari `{b}`", t.name),
        )
        .note(self.d.func(new).def.name.span, "one is here", "yang satu di sini")
        .note(self.d.func(old).def.name.span, "the other is here", "yang lain di sini")
        .help("give one of them another name", "beri salah satunya nama lain");
        self.diags.push(d);
    }

    /// Type of parameter `index` (without `self`) taken from the overridden method, for an
    /// unannotated parameter of an overriding method.
    pub fn inherited_param(&mut self, f: FnId, owner: Ty, index: usize) -> Option<Ty> {
        let name = self.d.func(f).key();
        if &*name == "__init__" {
            return None;
        }
        let FnOwner::Type(own) = self.d.func(f).owner else { return None };
        let mut at = self.in_line(owner, own).and_then(|t| self.base_type(t));
        while let Some(t) = at {
            let &TyK::Nom(d, _) = self.t.kind_ref(t) else { return None };
            if let Some(fs) = self.d.ty(d).methods.get(&name).cloned() {
                for g in fs {
                    let decl = self.d.func(g);
                    if let Some(te) = decl.params().get(index).and_then(|p| p.ty.clone()) {
                        let module = decl.module;
                        let env = self.owner_generics(g, t);
                        return Some(self.lower_type_in(&te, module, &env));
                    }
                }
            }
            at = self.base_type(t);
        }
        None
    }

    // -------------------------------------------------------- constructors

    /// Fields without an own natural zero value must be assigned in `__init__`.
    pub fn has_zero(&mut self, t: Ty) -> bool {
        matches!(
            self.kind(t),
            TyK::Int(_)
                | TyK::Float(_)
                | TyK::Bool
                | TyK::Str
                | TyK::List(_)
                | TyK::Dict(..)
                | TyK::Set(_)
                | TyK::Optional(_)
                | TyK::Weak(_)
                | TyK::NoneT
                | TyK::Error
        )
    }

    /// Default value of field `index`, checked in the scope of the class that declares it.
    pub fn field_default(&mut self, class: Ty, index: u32) -> Option<TExpr> {
        let (e, owner) = self.default_expr(class, index)?;
        let (name, ty) = self.fields(class)[index as usize].clone();
        let TyK::Nom(d, args) = self.t.get(owner) else { return None };
        let decl = self.d.ty(d);
        let module = decl.module;
        let env = decl.generics.iter().cloned().zip(args.iter().copied()).collect();
        Some(self.in_module(module, env, |s| {
            s.default_value(&name, e, |s| {
                let x = s.expr(e, Some(ty));
                s.field_keeps_default(x.ty, class, index);
                s.coerce(x, ty, &Why::Field(name))
            })
        }))
    }

    /// Checks the default `e` of the field `name`. A constructor call contains the defaults that it uses, so
    /// one that needs itself would never end.
    fn default_value(&mut self, name: &Name, e: &'a Expr, f: impl FnOnce(&mut Self) -> TExpr) -> TExpr {
        if self.endless_defaults.contains(&e.span) {
            return TExpr::error(e.span);
        }
        let key = (self.cur, e.span);
        // `make = Copy` in `class Copy`: the function makes an object with a function that makes an object ...
        let endless = self.outer_defaults.iter().filter(|k| **k == key).count() > 1;
        if endless || self.defaults.contains(&key) {
            self.diag(
                Diag::error(e.span, format!("the default of `{name}` needs `{name}` itself"), format!("nilai awal `{name}` memerlukan `{name}` sendiri"))
                    .help(format!("give `{name}` its value in `__init__`"), format!("beri `{name}` nilainya di `__init__`")),
            );
            return TExpr::error(e.span);
        }
        self.defaults.push(key);
        let x = f(self);
        self.defaults.pop();
        x
    }

    /// An abstract method (`@abstractmethod`) that objects of this class would lack.
    pub fn missing_method(&self, class: DeclId) -> Option<FnId> {
        self.all_missing(class).next()
    }

    /// The names of all of them in alphabetical order.
    pub fn missing_methods(&self, class: DeclId) -> Vec<String> {
        let names: std::collections::BTreeSet<_> = self.all_missing(class).map(|f| self.d.func(f).def.name.name.to_string()).collect();
        names.into_iter().collect()
    }

    fn all_missing(&self, class: DeclId) -> impl Iterator<Item = FnId> + '_ {
        let mut found = vec![];
        let mut at = Some(class);
        while let Some(d) = at {
            for f in &self.d.ty(d).method_list {
                if !self.d.func(*f).marks.is_abstract {
                    continue;
                }
                let own = self.d.find_method(class, &self.d.func(*f).key());
                if own.is_some_and(|(_, fs)| self.d.func(fs[0]).marks.is_abstract) {
                    found.push(*f);
                }
            }
            at = self.d.ty(d).base_decl;
        }
        found.into_iter()
    }

    /// The default of a field, which a subclass may have changed, and the class that gives it.
    pub(super) fn default_expr(&mut self, class: Ty, index: u32) -> Option<(&'a Expr, Ty)> {
        let (owner, own) = self.field_decl(class, index)?;
        let name = self.fields(class).get(index as usize)?.0.clone();
        let mut at = class;
        loop {
            let &TyK::Nom(d, _) = self.t.kind_ref(at) else { return None };
            if let Some(e) = self.d.ty(d).defaults.iter().find(|f| f.name == name).and_then(|f| f.default) {
                return Some((e, at));
            }
            if self.t.zonk(at) == self.t.zonk(owner) {
                return Some((self.d.ty(d).fields.get(own)?.default?, at));
            }
            at = self.base_type(at)?;
        }
    }

    pub(super) fn ctor_body(&mut self, class: Ty, init: Option<InstId>) -> (Vec<VarId>, TBlock) {
        let span = match self.t.get(class) {
            TyK::Nom(d, _) => self.d.ty(d).span,
            _ => Span::default(),
        };
        let stmt = |kind: TS| TStmt { kind, span };
        let (make, this) = self.temp("self", TExpr::new(TK::New, class, span));
        let mut out = vec![make];
        let fields = self.fields(class);
        let mut params = vec![];
        let place = |i: usize, t: Ty| TExpr::new(TK::Field(this.clone().boxed(), i as u32), t, span);
        match init {
            None => {
                for (i, (name, t)) in fields.iter().enumerate() {
                    let v = self.new_var(name, *t, span, VarKind::Temp);
                    self.flow().set_var(v);
                    params.push(v);
                    out.push(stmt(TS::Assign(place(i, *t), TExpr::new(TK::Var(v), *t, span))));
                }
            }
            Some(init) => {
                // The `__init__` of a data class sets the fields from its parameters, which have the same defaults.
                let def = match self.insts[init.ix()].kind {
                    InstKind::Fn(f) => Some(self.d.func(f).def).filter(|d| d.span == d.name.span),
                    _ => None,
                };
                let given = |n: &Name| def.is_some_and(|d| d.params.iter().any(|p| p.name.name == *n));
                for (i, (name, t)) in fields.iter().enumerate() {
                    let default = if given(name) { None } else { self.field_default(class, i as u32) };
                    let value = default.unwrap_or(TExpr::new(TK::Zero, *t, span));
                    out.push(stmt(TS::Assign(place(i, *t), value)));
                }
                let types = self.insts[init.ix()].params.clone();
                let mut args = vec![self.upcast_to(this.clone(), types[0])];
                for t in &types[1..] {
                    let v = self.new_var("arg", *t, span, VarKind::Temp);
                    params.push(v);
                    args.push(TExpr::new(TK::Var(v), *t, span));
                }
                out.push(stmt(TS::Expr(TExpr::new(TK::Call(init, args), UNIT, span))));
                let unset = self.insts[init.ix()].unset.clone();
                self.report_unset(class, unset, span);
            }
        }
        out.push(stmt(TS::Return(Some(this))));
        (params, out)
    }

    pub fn upcast_to(&mut self, e: TExpr, to: Ty) -> TExpr {
        if self.t.zonk(e.ty) == self.t.zonk(to) {
            return e;
        }
        let span = e.span;
        TExpr::new(TK::Upcast(e.boxed()), to, span)
    }

    /// The function that creates objects of `class` with this `__init__`.
    pub fn ctor(&mut self, class: Ty, init: Option<InstId>, at: Span) -> InstId {
        let class = self.t.zonk(class);
        let key = InstKey { func: None, init, self_ty: Some(class), generics: vec![], params: vec![] };
        if let Some(&i) = self.keys.get(&key) {
            return i;
        }
        let params = match init {
            Some(i) => self.insts[i.ix()].params[1..].to_vec(),
            None => self.fields(class).into_iter().map(|f| f.1).collect(),
        };
        let generics = match self.t.get(class) {
            TyK::Nom(d, args) => self.d.ty(d).generics.iter().cloned().zip(args.iter().copied()).collect(),
            _ => vec![],
        };
        let parent = self.ctxs.get(self.cur).map(|c| c.inst);
        let name = self.show(class);
        let trace = self.trace_of(&["new", &name, &self.t.show_all(&params)], Span::default(), at);
        let id = self.new_inst(Inst {
            kind: InstKind::Ctor { class, init },
            key: Some(Rc::new(key)),
            name,
            generics,
            self_ty: Some(class),
            params,
            ret: class,
            ret_inferred: false,
            state: InstState::Queued,
            body: None,
            diags: vec![],
            at,
            trace,
            parent,
            generic: false,
            never_returns: false,
            only_raises: false,
            leaks_self: false,
            unset: vec![],
            idle: false,
            wider: vec![],
        });
        if self.is_runaway(id) {
            let name = self.show(class);
            self.report_runaway(name.split('[').next().unwrap_or_default(), at, None);
            self.insts[id.ix()].state = InstState::Done;
            return id;
        }
        self.schedule(id, false);
        id
    }

    /// Fields of the class under construction that have no value at this point.
    pub fn unassigned_fields(&mut self) -> Vec<u32> {
        let Some(class) = self.cxr().init.as_ref().map(|i| i.class) else { return vec![] };
        let n = self.fields(class).len() as u32;
        let mut out = vec![];
        for i in 0..n {
            if !self.cxr().flow.dead && !self.cxr().flow.fields.contains(&i) && !self.has_default(class, i) {
                out.push(i);
            }
        }
        out
    }

    pub fn has_default(&mut self, class: Ty, index: u32) -> bool {
        self.default_expr(class, index).is_some()
    }

    /// `self` is used as a whole inside `__init__`.
    pub fn self_escapes(&mut self, span: Span) {
        if self.cxr().init.is_none() {
            return;
        }
        let missing = self.unassigned_fields();
        if let Some(i) = &mut self.cx().init {
            i.leaks = true;
            i.escapes.push((span, missing, None));
        }
    }

    /// The value of a struct under construction.
    pub fn struct_self(&mut self, span: Span) -> Option<TExpr> {
        let i = self.cxr().init.as_ref()?;
        let (class, vars) = (i.class, i.struct_fields.clone()?);
        let fields = vars.iter().map(|v| TExpr::new(TK::Var(*v), self.var_ty(*v), span)).collect();
        Some(TExpr::new(TK::StructLit(fields), class, span))
    }

    /// Every field must have a value when `__init__` ends.
    pub fn init_exit(&mut self, span: Span) {
        let missing = self.unassigned_fields();
        let Some(class) = self.cxr().init.as_ref().map(|i| i.class) else { return };
        if self.d_of(class).is_some_and(|d| self.d.ty(d).link.is_some()) {
            // The class that has this one among its base classes can give them a value.
            let i = self.cxr().inst;
            self.insts[i.ix()].unset.extend(missing);
            return;
        }
        self.report_unset(class, missing, span);
    }

    fn report_unset(&mut self, class: Ty, missing: Vec<u32>, span: Span) {
        let several = self.has_several(class);
        let mut told = false;
        let mut silent = vec![];
        for f in missing {
            let (name, ty) = self.fields(class)[f as usize].clone();
            let zero = self.has_zero(ty);
            if let Some((from, d)) = self.other_init(class, &name, zero).filter(|_| several) {
                if !silent.contains(&(from, zero)) {
                    self.diag(d);
                    silent.push((from, zero));
                }
            } else if let Some(mut d) = self.skipped_init(class, &name) {
                // One message for all fields. With a zero value the program can go on without `super()`.
                if zero {
                    d.severity = wear_syntax::diag::Severity::Warning;
                }
                if !told {
                    self.diag(d);
                }
                told = true;
            } else if !zero {
                let shown = self.show(ty);
                self.err(
                    span,
                    format!("field `{name}` (`{shown}`) has no value when `__init__` ends"),
                    format!("atribut `{name}` (`{shown}`) belum bernilai saat `__init__` selesai"),
                );
            }
        }
    }

    /// A method that was meant to be the `__init__` the class does not have: `_init_`, `__int__`.
    pub(super) fn misspelt_init(&self, class: Ty) -> Option<Diag> {
        let &TyK::Nom(id, _) = self.t.kind_ref(class) else { return None };
        if self.d.find_method(id, "__init__").is_some() {
            return None;
        }
        let f = self.d.ty(id).methods.values().flatten().map(|f| self.d.func(*f).def).find(|f| scan::meant_as_init(f))?;
        let name = &f.name.name;
        Some(
            Diag::error(
                f.name.span,
                format!("`{name}` is not called when an object is made"),
                format!("`{name}` tidak dipanggil saat objek dibuat"),
            )
            .help("the method for that is called `__init__`", "metode untuk itu bernama `__init__`"),
        )
    }

    /// `class D(A, B)`: no `__init__` that runs calls the one of `B`, where the field gets its value.
    fn other_init(&mut self, class: Ty, field: &Name, zero: bool) -> Option<(DeclId, Diag)> {
        let d = self.d_of(class)?;
        let sets = |c: &DeclId| {
            let t = self.d.ty(*c);
            let mut names = vec![];
            let inits = t.methods.get("__init__").into_iter().flatten();
            inits.for_each(|f| scan::init_fields(&self.d.func(*f).def.body, &mut names));
            names.iter().any(|n| n.0 == *field)
        };
        let from = self.d.ty(d).line.iter().copied().find(sets)?;
        let (name, above, span) = (&self.d.ty(d).name, &self.d.ty(from).name, self.d.ty(d).span);
        let own = self.d.ty(d).methods.get("__init__").map(|f| self.d.func(f[0]).def.name.span);
        let mut diag = Diag::error(
            own.unwrap_or(span),
            format!("a new `{name}` never runs the `__init__` of `{above}`: the field `{field}` gets no value"),
            format!("`{name}` yang baru tidak pernah menjalankan `__init__` milik `{above}`: atribut `{field}` tidak mendapat nilai"),
        )
        .help(
            format!("call `super().__init__(...)` in every `__init__`, or `{above}.__init__(self, ...)` in the one of `{name}`"),
            format!("panggil `super().__init__(...)` di setiap `__init__`, atau `{above}.__init__(diri, ...)` di milik `{name}`"),
        );
        if zero {
            diag.severity = wear_syntax::diag::Severity::Warning;
        }
        Some((from, diag))
    }

    /// The class or one above it has several base classes.
    fn has_several(&self, class: Ty) -> bool {
        self.d_of(class).is_some_and(|d| self.d.ty(d).line.iter().chain([&d]).any(|c| self.d.ty(*c).direct.len() > 1))
    }

    /// Why a field of `class` never gets a value, if it does in the `__init__` of a base class.
    pub(super) fn no_init(&mut self, class: Ty, field: &Name) -> Option<Diag> {
        let d = self.skipped_init(class, field)?;
        if self.has_several(class) { self.other_init(class, field, false).map(|x| x.1) } else { Some(d) }
    }

    /// The field gets its value in the `__init__` of a base class, which the one of `class` forgets to call.
    fn skipped_init(&self, class: Ty, field: &Name) -> Option<Diag> {
        let &TyK::Nom(id, _) = self.t.kind_ref(class) else { return None };
        let init = |id: DeclId| self.d.find_method(id, "__init__").map(|(owner, fs)| (owner, self.d.func(fs[0]))).filter(|f| !f.1.is_std);
        fn calls_init(b: &ast::Block) -> bool {
            let direct = |s| scan::stmt_exprs(s).any(|e| scan::calls_name(e, "__init__"));
            b.iter().any(|s| direct(s) || scan::child_blocks(s).any(calls_init))
        }
        let sets = |f: &ast::FuncDef| {
            let mut names = vec![];
            scan::init_fields(&f.body, &mut names);
            names.iter().any(|n| n.0 == *field)
        };
        let (owner, own) = init(id)?;
        if calls_init(&own.def.body) || sets(own.def) {
            return None;
        }
        let (base, first) = init(self.d.ty(owner).base_decl?)?;
        let (mut at, mut f) = (base, first);
        while !sets(f.def) {
            if !calls_init(&f.def.body) {
                return None;
            }
            (at, f) = init(self.d.ty(at).base_decl?)?;
        }
        let params = first.def.params.iter().skip(1).filter(|p| p.default.is_none() && !p.star && !p.rest);
        let call = format!("super().__init__({})", params.map(|p| &*p.name.name).collect::<Vec<_>>().join(", "));
        let (name, above) = (&self.d.ty(owner).name, &self.d.ty(at).name);
        Some(
            Diag::error(
                own.def.name.span,
                format!("`__init__` of `{name}` does not call the one of its base class: the field `{field}` of `{above}` gets no value"),
                format!("`__init__` milik `{name}` tidak memanggil yang ada di kelas induknya: atribut `{field}` milik `{above}` tidak mendapat nilai"),
            )
            .help(format!("write `{call}` in it first"), format!("tulis `{call}` di awalnya")),
        )
    }

    /// Gives back the fields of type `Json` that other code may see too early: they are none until then.
    pub(super) fn check_init_uses(&mut self, i: &InitCx) -> Vec<u32> {
        let fields = self.fields(i.class);
        let mut blank = vec![];
        for (span, missing, by) in &i.escapes {
            for f in missing {
                let (name, ty) = &fields[*f as usize];
                if let (Some(m), false) = (by, self.has_zero(*ty)) {
                    self.err(
                        *span,
                        format!("`{m}` reads the field `{name}`, which has no value yet"),
                        format!("`{m}` membaca atribut `{name}`, yang belum bernilai"),
                    );
                } else if self.is_json(*ty) && i.struct_fields.is_none() {
                    blank.extend((!blank.contains(f)).then_some(*f));
                } else if !self.has_zero(*ty) && !self.unset_field(i.class, *f, *span) && !self.comes_later(i.class, *f, name) {
                    self.err(
                        *span,
                        format!("field `{name}` must be assigned before `self` is used here"),
                        format!("atribut `{name}` harus diisi sebelum `self` dipakai di sini"),
                    );
                }
            }
        }
        for (span, f) in &i.early {
            let (name, ty) = &fields[*f as usize];
            if !self.has_zero(*ty) {
                self.err(
                    *span,
                    format!("field `{name}` is read before it has a value"),
                    format!("atribut `{name}` dibaca sebelum diberi nilai"),
                );
            }
        }
        blank
    }

    /// `self.n = 1` in `__init__` calls `__setattr__` while `self.pen` has no value yet: everything starts again with a
    /// field that may have none, as in `late_fields.rs`.
    fn unset_field(&mut self, class: Ty, field: u32, span: Span) -> bool {
        let name = self.fields(class)[field as usize].0.clone();
        let Some((TyK::Nom(d, _), _)) = self.field_decl(class, field).map(|(t, i)| (self.t.get(t), i)) else { return false };
        let asked = self.find_method(class, &hook(SET, &name), Some(1)).is_some() && !self.strict && !self.d.ty(d).frozen;
        if !asked || self.outside.iter().any(|o| o.0 == d && o.1 == name) {
            return false;
        }
        self.outside.push((d, name, span));
        self.start_again = true;
        true
    }

    /// `self.note = none` for these fields
    pub(super) fn blank_fields(&mut self, fields: Vec<u32>, me: TExpr) -> TBlock {
        let (all, span) = (self.fields(me.ty), me.span);
        let none = |s: &mut Self, ty: Ty| s.coerce(TExpr::new(TK::None, NONE_T, span), ty, &Why::Value);
        let one = |f: u32| {
            let ty = all[f as usize].1;
            let place = TExpr::new(TK::Field(me.clone().boxed(), f), ty, span);
            TStmt { kind: TS::Assign(place, none(self, ty)), span }
        };
        fields.into_iter().map(one).collect()
    }

    /// The field has no value when `self` is used as a whole: everything starts again with one that may be read too early,
    /// see `late_fields.rs`. False: that is not possible.
    fn comes_later(&mut self, class: Ty, index: u32, name: &Name) -> bool {
        let Some((owner, _)) = self.field_decl(class, index) else { return false };
        let &TyK::Nom(d, _) = self.t.kind_ref(owner) else { return false };
        let t = self.d.ty(d);
        let open = !self.strict && t.kind == TypeKind::Class && !t.frozen && !self.is_std_mod(t.module);
        if !open || self.outside.iter().any(|o| o.0 == d && o.1 == *name) {
            return false;
        }
        let span = t.span;
        self.outside.push((d, name.clone(), span));
        self.start_again = true;
        true
    }

    // ----------------------------------------------------------- constants

    /// `const X = 5`: reads become the literal itself.
    pub(super) fn literal_const(&mut self, g: GlobId) {
        let decl = &self.d.globals[g.ix()];
        let Some(value) = decl.value.filter(|_| decl.is_const) else { return };
        let ty = self.globals[g.ix()].ty;
        let (neg, inner) = match &value.kind {
            ExprKind::Unary(ast::UnOp::Neg, e) => (true, &**e),
            _ => (false, value),
        };
        let lit = match &inner.kind {
            ExprKind::Int(v) => {
                let v = if neg { -(*v as i128) } else { *v as i128 };
                if v > i64::MAX as i128 || v < i64::MIN as i128 {
                    return;
                }
                TExpr::new(TK::Int(v), INT, value.span)
            }
            ExprKind::Float(v) => TExpr::new(TK::Float(if neg { -v } else { *v }), FLOAT, value.span),
            ExprKind::Str(s) if !neg => TExpr::new(TK::Str(s.clone()), STR, value.span),
            ExprKind::Bool(b) if !neg => TExpr::new(TK::Bool(*b), BOOL, value.span),
            _ => return,
        };
        let lit = match (self.t.get(ty), &lit.kind) {
            (TyK::Var(_), _) => {
                self.t.unify(ty, lit.ty);
                lit
            }
            (TyK::Float(_), TK::Int(v)) => TExpr::new(TK::Float(*v as f64), ty, lit.span),
            (TyK::Int(k), TK::Int(v)) if *v >= k.min() && *v <= k.max() => TExpr { ty, ..lit },
            _ if self.t.shallow(ty) == lit.ty => lit,
            _ => return, // the declaration itself reports the mismatch
        };
        self.globals[g.ix()].literal = Some(lit);
    }
}

/// `def area(self): pass`, perhaps with a docstring.
pub(super) fn is_empty(def: &ast::FuncDef) -> bool {
    def.body.iter().all(|s| matches!(&s.kind, ast::StmtKind::Pass | ast::StmtKind::Expr(ast::Expr { kind: ast::ExprKind::Str(_), .. })))
}

/// Every way through the function that it shows ends with an error.
fn only_raises(f: &ast::FuncDef) -> bool {
    matches!(f.body.last().map(|s| &s.kind), Some(ast::StmtKind::Raise(..))) && !scan_has_return(&f.body)
}
