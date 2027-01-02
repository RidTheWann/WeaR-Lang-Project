//! Declaration tables: every function, type, alias, extern and global of the program, and the
//! scope of each module.

use crate::open_attrs::Attrs;
use crate::tir::Stop;
use crate::class_attrs::ClassAttrs;
use crate::late_fields::Outside;
use crate::linear::Link;
use crate::modules::{imports_std, Loaded, ModId, Parsed, PRELUDE};
use crate::scan::{self, Name};
use crate::ty::{DeclId, Ty};
use std::borrow::Cow;
use std::ops::Deref;
use std::rc::Rc;
use wear_ir::IntKind;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::map::{HashMap, HashSet};
use wear_syntax::name::AsName;
use wear_syntax::source::Span;

macro_rules! id {
    ($($name:ident),*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);
        impl $name {
            pub fn ix(self) -> usize { self.0 as usize }
        }
    )*};
}
id!(FnId, GlobId, ExtId, AliasId, ExtendId);

/// Functions whose calls the checker handles itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Bi {
    Print,
    Eprint,
    Str,
    Repr,
    Type,
    Int(IntKind),
    Float,
    F32,
    Bool,
    Range,
    Args,
    Exit,
    Panic,
    IsInstance,
    /// Library: stops the program or raises the error.
    Stop(Stop),
    /// Library: does `Stop` raise the error here?
    Raises(Stop),
    HasAttr,
    Callable,
    /// `dataclasses.replace` and `dataclasses.asdict`
    DataReplace,
    DataDict,
    DataTuple,
    DataFields,
    IsData,
    /// Library: `__clone`, `__parts` and `__refill` of the module `copy`.
    Clone,
    /// Library: an object as one of the first class above its own.
    Top,
    /// Library: `<class 'collections.Counter'>` for a list of them.
    ClassOfAll,
    /// Library: a method of an object of any class, see check/asking.rs.
    Ask,
    Parts,
    Refill,
    /// Library: values for other processes, see check/sending.rs.
    Sendable,
    Send,
    Receive,
    /// Library: runs a coroutine up to its next pause and tells whether it has ended.
    Ended,
    /// Library: what a coroutine has put into its field for the result.
    Handed,
    /// Library: `__Step[T]` of a `T` and back.
    Step,
    Unstep,
    /// Library: `(f(x[0]), f(x[1]), ...)` for a tuple of different types.
    EachPart,
    /// `vars(x)`, `getattr(x, name)` and the like, and what the methods do that answer, see check/attrs.rs.
    Attrs(Attrs),
    DictOf,
    OwnAttrs(Attrs),
    /// See [`crate::open_attrs::PUT`].
    OwnPut,
    MoreOf,
    /// The values in the body of a class that stood here, see `nested.rs`.
    ClassBody,
}

pub const BUILTINS: &[(&str, Bi)] = &[
    ("print", Bi::Print),
    ("eprint", Bi::Eprint),
    ("str", Bi::Str),
    ("repr", Bi::Repr),
    ("type", Bi::Type),
    ("int", Bi::Int(IntKind::I64)),
    ("i64", Bi::Int(IntKind::I64)),
    ("i8", Bi::Int(IntKind::I8)),
    ("i16", Bi::Int(IntKind::I16)),
    ("i32", Bi::Int(IntKind::I32)),
    ("u8", Bi::Int(IntKind::U8)),
    ("byte", Bi::Int(IntKind::U8)),
    ("u16", Bi::Int(IntKind::U16)),
    ("u32", Bi::Int(IntKind::U32)),
    ("u64", Bi::Int(IntKind::U64)),
    ("float", Bi::Float),
    ("f64", Bi::Float),
    ("f32", Bi::F32),
    ("bool", Bi::Bool),
    ("range", Bi::Range),
    ("args", Bi::Args),
    ("exit", Bi::Exit),
    ("panic", Bi::Panic),
    ("isinstance", Bi::IsInstance),
    ("__stop_key", Bi::Stop(Stop::Key)),
    ("__stop_index", Bi::Stop(Stop::Index)),
    ("__stop_value", Bi::Stop(Stop::Value)),
    ("__stop_zero", Bi::Stop(Stop::Zero)),
    ("__stop_overflow", Bi::Stop(Stop::Overflow)),
    ("__raises_value", Bi::Raises(Stop::Value)),
    ("__raises_index", Bi::Raises(Stop::Index)),
    ("__raises_zero", Bi::Raises(Stop::Zero)),
    ("__raises_overflow", Bi::Raises(Stop::Overflow)),
    (crate::reflect::HAS, Bi::HasAttr),
    ("callable", Bi::Callable),
    ("__replace", Bi::DataReplace),
    ("__asdict", Bi::DataDict),
    ("__astuple", Bi::DataTuple),
    ("__fields", Bi::DataFields),
    ("__is_dataclass", Bi::IsData),
    ("__clone", Bi::Clone),
    ("__top", Bi::Top),
    ("__class_of_all", Bi::ClassOfAll),
    ("__ask", Bi::Ask),
    ("__parts", Bi::Parts),
    ("__refill", Bi::Refill),
    ("__sendable", Bi::Sendable),
    ("__send", Bi::Send),
    ("__receive", Bi::Receive),
    ("__ended", Bi::Ended),
    ("__handed", Bi::Handed),
    ("__step", Bi::Step),
    ("__unstep", Bi::Unstep),
    ("__each_part", Bi::EachPart),
    ("vars", Bi::Attrs(Attrs::Vars)),
    ("dir", Bi::Attrs(Attrs::Dir)),
    ("getattr", Bi::Attrs(Attrs::Get)),
    ("setattr", Bi::Attrs(Attrs::Set)),
    ("hasattr", Bi::Attrs(Attrs::Has)),
    (crate::open_attrs::DICT, Bi::DictOf),
    ("__own_vars", Bi::OwnAttrs(Attrs::Vars)),
    ("__own_dir", Bi::OwnAttrs(Attrs::Dir)),
    ("__own_get", Bi::OwnAttrs(Attrs::Get)),
    ("__own_set", Bi::OwnAttrs(Attrs::Set)),
    ("__own_has", Bi::OwnAttrs(Attrs::Has)),
    (crate::open_attrs::PUT, Bi::OwnPut),
    (crate::open_attrs::GET_MORE, Bi::MoreOf),
    (crate::nested::BODY, Bi::ClassBody),
];

/// The functions of one name. Mostly it is a single one, so that an [`Entry`] is copied without an allocation.
#[derive(Clone, Debug, Default)]
pub enum Funcs {
    #[default]
    None,
    One(FnId),
    More(Rc<[FnId]>),
}

impl Deref for Funcs {
    type Target = [FnId];
    fn deref(&self) -> &[FnId] {
        match self {
            Funcs::None => &[],
            Funcs::One(f) => std::slice::from_ref(f),
            Funcs::More(fs) => fs,
        }
    }
}

impl FromIterator<FnId> for Funcs {
    fn from_iter<I: IntoIterator<Item = FnId>>(fs: I) -> Funcs {
        let fs: Vec<FnId> = fs.into_iter().collect();
        match fs[..] {
            [] => Funcs::None,
            [f] => Funcs::One(f),
            _ => Funcs::More(fs.into()),
        }
    }
}

/// Everything one name can mean in a module. Variables and functions do not collide.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub var: Option<GlobId>,
    pub funcs: Funcs,
    pub ty: Option<DeclId>,
    pub alias: Option<AliasId>,
    pub module: Option<ModId>,
    /// `import a.b` makes `a` a package that has `b`.
    pub package: Option<Rc<HashMap<Name, Entry>>>,
    pub ext: Option<ExtId>,
    pub builtin: Option<Bi>,
}

impl Entry {
    /// The module that `import a.b.c` names by the parts `path`.
    fn place(&mut self, path: &[Ident], m: ModId) {
        match path {
            [] => self.module = Some(m),
            [first, rest @ ..] => {
                let parts = Rc::make_mut(self.package.get_or_insert_with(Default::default));
                parts.entry(first.name.clone()).or_default().place(rest, m);
            }
        }
    }

    /// `name` of the module or package this is, or the class `name` in the body of this class.
    pub fn member(&self, d: &Decls, name: &str) -> Option<Entry> {
        if let Some(t) = self.ty.filter(|_| self.module.is_none()) {
            return d.inner_class(t, name);
        }
        let part = self.package.as_ref().and_then(|p| p.get(name));
        part.or_else(|| d.scopes[self.module?.0 as usize].get(name)).cloned()
    }

    fn merge(&mut self, o: &Entry) {
        self.var = o.var.or(self.var);
        let callable = !o.funcs.is_empty() || o.ty.is_some() || o.ext.is_some() || o.builtin.is_some();
        if callable {
            self.funcs = o.funcs.clone();
            self.ty = o.ty;
            self.ext = o.ext;
            self.builtin = o.builtin;
        }
        self.alias = o.alias.or(self.alias);
        self.module = o.module.or(self.module);
        self.package = o.package.clone().or(self.package.take());
    }
    pub fn is_callable(&self) -> bool {
        !self.funcs.is_empty() || self.ty.is_some() || self.ext.is_some() || self.builtin.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FnOwner {
    None,
    Type(DeclId),
    Extend(ExtendId),
}

pub struct FnDecl<'a> {
    pub module: ModId,
    pub owner: FnOwner,
    pub def: &'a FuncDef,
    /// Method without `self`.
    pub is_static: bool,
    pub marks: Marks,
    pub is_std: bool,
    /// For functions defined inside other functions: visible sibling functions and type parameters
    /// of the enclosing instance.
    pub nested: Option<Rc<NestedEnv>>,
}

/// What the decorators of a function say. `decorate.rs` reduces them to these.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    /// `@property`: read like a field.
    pub getter: bool,
    /// `@name.setter`: runs when `name` is assigned. Kept under the name of [`setter_name`].
    pub setter: bool,
    /// `@abstractmethod`: every class of which objects are created must override it.
    pub is_abstract: bool,
    /// `@cache`: remembers its results.
    pub cache: bool,
    /// The results are in a `__Cache` of the library, see `decorate/counted.rs`.
    pub counted: bool,
    /// `__qualname__` of what a decorator without `@wraps` returned: `timed.<locals>.wrapper`.
    pub called: Option<Name>,
}

/// Where the setter of a property is found among the methods; no name in a program looks like it.
pub fn setter_name(name: &str) -> String {
    format!("{name}=")
}

/// The mark of a function whose value keeps its type, see `decorate.rs::keep_types`.
pub const KEEPS_TYPES: &str = "keeps_types";

/// The function has the decorator `mark` (after `decorate.rs` has simplified them).
pub fn has_mark(def: &FuncDef, mark: &str) -> bool {
    def.decorators.iter().any(|d| matches!(&d.expr.kind, ExprKind::Name(n) if &**n == mark))
}

/// The text in the mark `@called("...")` of `decorate.rs`.
pub fn called_mark(def: &FuncDef) -> Option<Name> {
    def.decorators.iter().find_map(|d| match &d.expr.kind {
        ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "called") => match args.first().map(|a| &a.value.kind) {
            Some(ExprKind::Str(s)) => Some(Name::new(s)),
            _ => None,
        },
        _ => None,
    })
}

/// `f` in the mark `@called(f)`, which `decorate.rs` writes for `@wraps(f)`.
pub fn wrapped_name(def: &FuncDef) -> Option<&Name> {
    def.decorators.iter().find_map(|d| match &d.expr.kind {
        ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "called") => match args.first().map(|a| &a.value.kind) {
            Some(ExprKind::Name(f)) => Some(f),
            _ => None,
        },
        _ => None,
    })
}

/// `__name__` of the function
pub fn short_name(def: &FuncDef) -> String {
    match called_mark(def) {
        Some(m) => m.rsplit('.').next().unwrap_or(&m).to_string(),
        None => crate::star_lambdas::shown(def.name.name.split(['.', '@']).next().unwrap_or_default()).to_string(),
    }
}

pub struct NestedEnv {
    pub funcs: HashMap<Name, FnId>,
    pub generics: Vec<(Name, Ty)>,
}

impl FnDecl<'_> {
    pub fn has_self(&self) -> bool {
        self.owner != FnOwner::None && !self.is_static
    }
    /// Parameters without `self`.
    pub fn params(&self) -> &[Param] {
        if self.has_self() { &self.def.params[1..] } else { &self.def.params }
    }
    pub fn name(&self) -> &Name {
        &self.def.name.name
    }
    /// The name a method is found under.
    pub fn key(&self) -> Name {
        match &**self.name() {
            _ if self.owner == FnOwner::None => self.name().clone(),
            // Python's name for `__div__`
            "__truediv__" => "__div__".into(),
            "__rtruediv__" => "__rdiv__".into(),
            "__itruediv__" => "__idiv__".into(),
            n if self.marks.setter => setter_name(n).into(),
            _ => self.name().clone(),
        }
    }
    /// Smallest and largest number of arguments.
    pub fn arity(&self) -> (usize, usize) {
        let ps = self.params();
        let need = ps.iter().filter(|p| p.default.is_none() && !p.star).count();
        (need, if self.star() || ps.iter().any(|p| p.rest) { usize::MAX } else { ps.len() })
    }
    /// Has a parameter `*args`.
    pub fn star(&self) -> bool {
        self.def.params.iter().any(|p| p.star)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeKind {
    Class,
    Struct,
    Enum,
}

#[derive(Clone)]
pub struct FieldDecl<'a> {
    pub name: Name,
    pub ty: Option<&'a TypeExpr>,
    pub default: Option<&'a Expr>,
    pub span: Span,
    /// It has no value until some method assigns it, see `late_fields.rs`.
    pub late: bool,
}

pub struct TypeDecl<'a> {
    pub kind: TypeKind,
    pub module: ModId,
    pub name: Name,
    pub span: Span,
    pub generics: Vec<Name>,
    pub base: Option<&'a TypeExpr>,
    /// `Clickable` in `class Button(Widget, Clickable)`
    pub more: &'a [TypeExpr],
    pub unsaid: &'a [(usize, Name)],
    /// The base classes as the program names them.
    pub direct: Vec<(DeclId, &'a TypeExpr)>,
    /// The class that this one adds to in memory. With several base classes it may be a link, see `linear`.
    pub base_decl: Option<DeclId>,
    /// The class and all classes above it in the order in which they are searched.
    pub line: Vec<DeclId>,
    pub link: Option<Link>,
    pub fields: Vec<FieldDecl<'a>>,
    /// `legs = 3` for a field that a base class declares: objects of this class start with it.
    pub defaults: Vec<FieldDecl<'a>>,
    pub consts: Vec<(Name, GlobId)>,
    pub methods: HashMap<Name, Vec<FnId>>,
    /// See `implied`.
    pub implied: HashMap<Name, FnId>,
    /// Methods in source order, for checks that must be deterministic.
    pub method_list: Vec<FnId>,
    pub variants: &'a [VariantDef],
    /// Direct subclasses.
    pub children: Vec<DeclId>,
    /// `@dataclass(frozen=True)`: fields are only assigned in `__init__`.
    pub frozen: bool,
}

pub struct AliasDecl<'a> {
    pub module: ModId,
    pub generics: Vec<Name>,
    pub ty: &'a TypeExpr,
}

pub struct ExternInfo<'a> {
    pub module: ModId,
    pub def: &'a ExternDef,
}

pub struct ExtendDecl<'a> {
    pub module: ModId,
    pub ty: &'a TypeExpr,
}

pub struct GlobDecl<'a> {
    pub module: ModId,
    pub name: Name,
    pub span: Span,
    pub is_const: bool,
    pub ty: Option<&'a TypeExpr>,
    /// `const X = <expr>` with this value.
    pub value: Option<&'a Expr>,
    /// Some function assigns it (`global x`), so calls may change it.
    pub assigned_in_funcs: bool,
}

pub struct Decls<'a> {
    pub fns: Vec<FnDecl<'a>>,
    pub types: Vec<TypeDecl<'a>>,
    pub aliases: Vec<AliasDecl<'a>>,
    pub externs: Vec<ExternInfo<'a>>,
    pub extends: Vec<ExtendDecl<'a>>,
    /// Methods of `extend` blocks by name.
    pub extend_methods: HashMap<Name, Vec<FnId>>,
    pub globals: Vec<GlobDecl<'a>>,
    pub scopes: Vec<HashMap<Name, Entry>>,
    /// Those of [`BUILTINS`].
    builtins: HashMap<Name, Entry>,
    pub error_class: Option<DeclId>,
    /// For every module the type `Json`, if the module imports `json`: the type of literals that
    /// mix types.
    pub json: Vec<Option<DeclId>>,
    /// Names of the first parameter of class methods: `cls`.
    pub cls_names: HashSet<Name>,
    /// `iter` of the prelude, the type of generators.
    pub iter_class: Option<DeclId>,
    /// `coroutine` and `async_iter`, the types of functions with `async`, and `__Nothing`.
    pub coro_class: Option<DeclId>,
    pub async_iter_class: Option<DeclId>,
    pub nothing_class: Option<DeclId>,
    /// `StopIteration`, `__StopWith` and `__Sending` for generators that return a value.
    pub stop_classes: Option<[DeclId; 3]>,
    /// `__Lost`, the result of a task that may be of several types.
    pub lost_class: Option<DeclId>,
    pub outcome_class: Option<DeclId>,
}

/// `outside`: fields that code outside the classes makes; none with `--strict`.
pub fn collect<'a>(l: &'a Loaded, outside: Option<&[Outside]>, diags: &mut Vec<Diag>) -> Decls<'a> {
    let mut c = Collector {
        l,
        outside,
        diags,
        attrs: ClassAttrs::collect(l),
        d: Decls {
            fns: vec![],
            types: vec![],
            aliases: vec![],
            externs: vec![],
            extends: vec![],
            extend_methods: HashMap::default(),
            globals: vec![],
            scopes: vec![],
            builtins: BUILTINS.iter().map(|b| (b.0.into(), Entry { builtin: Some(b.1), ..Entry::default() })).collect(),
            error_class: None,
            json: vec![],
            cls_names: HashSet::default(),
            iter_class: None,
            coro_class: None,
            async_iter_class: None,
            nothing_class: None,
            stop_classes: None,
            lost_class: None,
            outcome_class: None,
        },
    };
    for m in 0..l.mods.len() {
        c.module(ModId(m as u32));
        if m == PRELUDE.0 as usize {
            let class = |name: &str| c.d.scopes[m].get(name).and_then(|e| e.ty);
            (c.d.error_class, c.d.iter_class) = (class("Error"), class("iter"));
            if let Some(d) = c.d.error_class.filter(|_| l.says_exception) {
                c.d.types[d.0 as usize].name = "Exception".into();
            }
            (c.d.coro_class, c.d.async_iter_class) = (class("coroutine"), class("async_iter"));
            (c.d.nothing_class, c.d.outcome_class) = (class("__Nothing"), class("__Outcome"));
            c.d.stop_classes = class("StopIteration").zip(class("__StopWith")).zip(class("__Sending")).map(|((a, b), c)| [a, b, c]);
            c.d.lost_class = class("__Lost");
        }
    }
    let mut d = c.d;
    crate::inner_classes::replaced(&d, l, diags);
    let module = l.mods.iter().position(|m| m.is_std && m.name == "json").map(|m| ModId(m as u32));
    let json = module.and_then(|m| d.scopes[m.0 as usize].get("Json")).and_then(|e| e.ty);
    let sees = |s: &HashMap<Name, Entry>| s.values().any(|e| (e.module.is_some() && e.module == module) || e.ty == json);
    // These are for such values, too.
    let shows = |m: &Parsed| m.mixes || !m.is_std && ["csv", "pprint", "logging", "unittest"].iter().any(|n| imports_std(l, &m.ast.body, n));
    d.json = d.scopes.iter().zip(&l.mods).map(|(s, m)| json.filter(|_| sees(s) || shows(m))).collect();
    let found = l.implied.get_or_init(|| crate::implied::find(&d, l));
    crate::implied::declare(&mut d, found);
    d
}

struct Collector<'a, 'd> {
    l: &'a Loaded,
    outside: Option<&'d [Outside]>,
    diags: &'d mut Vec<Diag>,
    attrs: ClassAttrs,
    d: Decls<'a>,
}

fn dup(name: &str, what: (&str, &str), at: Span, first: Span) -> Diag {
    Diag::error(at, format!("{} `{name}` is defined twice", what.0), format!("{} `{name}` didefinisikan dua kali", what.1))
        .note(first, "first defined here", "pertama kali didefinisikan di sini")
}

impl<'a> Collector<'a, '_> {
    fn module(&mut self, m: ModId) {
        let parsed = &self.l.mods[m.0 as usize];
        let is_std = parsed.is_std;
        let body = &parsed.ast.body;
        // Imports first: the module's own definitions win over imported names.
        let mut scope: HashMap<Name, Entry> = HashMap::default();
        for s in body {
            if let StmtKind::Import(i) = &s.kind {
                self.import(i, s.span, &mut scope);
            }
        }
        let mut own: HashMap<Name, Entry> = HashMap::default();
        let mut spans: HashMap<Name, Span> = HashMap::default();
        for s in body {
            self.item(m, is_std, s, &mut own, &mut spans);
        }
        let assigned = scan::plain_locals(body, &[], true);
        let mut names: Vec<(Name, Span)> = assigned.into_iter().collect();
        let (mut in_funcs, in_lambdas) = match &parsed.facts {
            Some(f) => (f.globals.clone(), f.lambda_writes.clone()),
            None => (vec![], scan::lambda_writes(body).into_iter().collect()),
        };
        if parsed.facts.is_none() {
            scan::declared_globals(body, &mut in_funcs);
        }
        for i in &in_funcs {
            // `global x` may refer to a variable imported from a v1 style file import.
            let imported = scope.get(&i.name).is_some_and(|e| e.var.is_some());
            if !imported && !names.iter().any(|n| n.0 == i.name) {
                names.push((i.name.clone(), i.span));
            }
        }
        names.sort_by_key(|n| n.1);
        for (name, span) in names {
            // A file import shares its variables: assigning to one here does not create another.
            if scope.get(&name).and_then(|e| e.var).is_some_and(|g| self.shared_var(body, g)) {
                continue;
            }
            let g = GlobId(self.d.globals.len() as u32);
            self.d.globals.push(GlobDecl {
                module: m,
                name: name.clone(),
                span,
                is_const: false,
                ty: None,
                value: None,
                assigned_in_funcs: false,
            });
            own.entry(name).or_default().var = Some(g);
        }
        for s in body {
            if let StmtKind::Decl { kind, target, ty, value } = &s.kind {
                if let ExprKind::Name(n) = &target.kind {
                    if let Some(g) = own.get(n).and_then(|e| e.var) {
                        let g = &mut self.d.globals[g.ix()];
                        if g.span == target.span {
                            g.ty = ty.as_ref();
                            if *kind == DeclKind::Const {
                                g.is_const = true;
                                g.value = value.as_ref();
                            }
                        } else if g.ty.is_none() && *kind == DeclKind::Bare {
                            g.ty = ty.as_ref();
                        }
                    }
                }
            }
        }
        for i in &in_funcs {
            let var = own.get(&i.name).and_then(|e| e.var).or(scope.get(&i.name).and_then(|e| e.var));
            if let Some(g) = var {
                self.d.globals[g.ix()].assigned_in_funcs = true;
            }
        }
        for n in in_lambdas {
            if let Some(g) = own.get(&n).and_then(|e| e.var) {
                self.d.globals[g.ix()].assigned_in_funcs = true;
            }
        }
        for (name, e) in own {
            scope.entry(name).or_default().merge(&e);
        }
        // Aliases may name functions of the same module that come later.
        for s in body {
            if let StmtKind::Alias { name, target } = &s.kind {
                let e = scope.get(&target.name).cloned().filter(|e| e.is_callable());
                let e = e.or_else(|| self.d.builtins.get(&target.name).cloned());
                let prelude = self.d.scopes.get(PRELUDE.0 as usize);
                let e = e.or_else(|| prelude?.get(&target.name).cloned().filter(|e| e.is_callable()));
                match e {
                    Some(mut e) => {
                        e.var = None;
                        scope.entry(name.name.clone()).or_default().merge(&e);
                    }
                    None => self.diags.push(Diag::error(
                        target.span,
                        format!("unknown function `{}`", target.name),
                        format!("fungsi `{}` tidak dikenal", target.name),
                    )),
                }
            }
        }
        self.d.scopes.push(scope);
        self.bases(m);
    }

    /// The variable came in through `import "file.wr"`.
    fn shared_var(&self, body: &'a Block, g: GlobId) -> bool {
        body.iter().any(|s| {
            matches!(&s.kind, StmtKind::Import(Import::File { .. }))
                && self.l.imports.get(&s.span).is_some_and(|m| {
                    self.d.scopes[m.0 as usize].get(&self.d.globals[g.ix()].name).is_some_and(|e| e.var == Some(g))
                })
        })
    }

    fn import(&mut self, i: &'a Import, at: Span, scope: &mut HashMap<Name, Entry>) {
        let Some(&m) = self.l.imports.get(&at) else { return };
        match i {
            Import::Module { path, alias } => {
                let name = alias.as_ref().or(path.last());
                if let Some(name) = name {
                    scope.entry(name.name.clone()).or_default().module = Some(m);
                }
                if let ([first, rest @ ..], None) = (&path[..], alias) {
                    let e = scope.entry(first.name.clone()).or_default();
                    e.place(rest, m);
                    e.module = e.module.or(self.l.parents.get(&at).copied());
                }
            }
            Import::File { .. } => {
                for (name, e) in &self.d.scopes[m.0 as usize] {
                    if !name.starts_with('_') {
                        scope.entry(name.clone()).or_default().merge(e);
                    }
                }
            }
            Import::From { names, .. } if names.is_empty() => {
                for (name, e) in &self.d.scopes[m.0 as usize] {
                    let own = Entry {
                        var: e.var.filter(|g| self.d.globals[g.ix()].module == m),
                        funcs: e.funcs.iter().copied().filter(|f| self.d.fns[f.ix()].module == m).collect(),
                        ty: e.ty.filter(|t| self.d.types[t.0 as usize].module == m),
                        alias: e.alias.filter(|a| self.d.aliases[a.ix()].module == m),
                        module: None,
                        package: None,
                        ext: e.ext.filter(|x| self.d.externs[x.ix()].module == m),
                        builtin: None,
                    };
                    if !name.starts_with('_') && (own.is_callable() || own.var.is_some() || own.alias.is_some()) {
                        scope.entry(name.clone()).or_default().merge(&own);
                    }
                }
            }
            Import::From { path, names } => {
                for (name, alias) in names {
                    let source = &self.d.scopes[m.0 as usize];
                    match source.get(&name.name) {
                        Some(e) => {
                            let e = e.clone();
                            scope.entry(alias.as_ref().unwrap_or(name).name.clone()).or_default().merge(&e);
                        }
                        None if self.l.mods[m.0 as usize].is_std && crate::decorate::PYTHON_NAMES.contains(&&*name.name) => {}
                        None => {
                            let module = path.iter().map(|p| &*p.name).collect::<Vec<_>>().join(".");
                            let mut d = Diag::error(
                                name.span,
                                format!("module `{module}` has no `{}`", name.name),
                                format!("modul `{module}` tidak punya `{}`", name.name),
                            );
                            if let Some((en, id)) = instead(&module, &name.name) {
                                d = d.help(en, id);
                            } else if self.l.parts.contains(&name.span) {
                                let part = &name.name;
                                d = d.help(
                                    format!("`{part}` is a module of its own; write `import {module}.{part} as {part}`"),
                                    format!("`{part}` adalah modul tersendiri; tulis `impor {module}.{part} sebagai {part}`"),
                                );
                            } else if let Some(b) = scan::best_match(&name.name, source.keys().map(|k| &**k)) {
                                d = d.help(format!("did you mean `{b}`?"), format!("maksud Anda `{b}`?"));
                            }
                            self.diags.push(d);
                        }
                    }
                }
            }
        }
    }

    fn claim(&mut self, spans: &mut HashMap<Name, Span>, name: &Ident, what: (&str, &str)) -> bool {
        if let Some(&first) = spans.get(&name.name) {
            self.diags.push(dup(&name.name, what, name.span, first));
            return false;
        }
        spans.insert(name.name.clone(), name.span);
        true
    }

    fn item(
        &mut self,
        m: ModId,
        is_std: bool,
        s: &'a Stmt,
        own: &mut HashMap<Name, Entry>,
        spans: &mut HashMap<Name, Span>,
    ) {
        match &s.kind {
            StmtKind::Func(f) => {
                // `iter` is a type and a function.
                let overload = is_std && own.get(&f.name.name).is_some_and(|e| !e.funcs.is_empty() || e.ty.is_some());
                if !overload && !self.claim(spans, &f.name, ("function", "fungsi")) {
                    return;
                }
                let id = self.func(m, is_std, FnOwner::None, f);
                let e = own.entry(f.name.name).or_default();
                e.funcs = e.funcs.iter().copied().chain([id]).collect();
            }
            StmtKind::Class(c) => {
                if !self.claim(spans, &c.name, ("type", "tipe")) {
                    return;
                }
                let id = self.class(m, is_std, c);
                own.entry(c.name.name.clone()).or_default().ty = Some(id);
            }
            StmtKind::Enum(e) => {
                if !self.claim(spans, &e.name, ("type", "tipe")) {
                    return;
                }
                let id = self.enumeration(m, is_std, e);
                own.entry(e.name.name.clone()).or_default().ty = Some(id);
            }
            StmtKind::Extern(e) => {
                if !self.claim(spans, &e.name, ("function", "fungsi")) {
                    return;
                }
                let id = ExtId(self.d.externs.len() as u32);
                self.d.externs.push(ExternInfo { module: m, def: e });
                own.entry(e.name.name.clone()).or_default().ext = Some(id);
            }
            StmtKind::TypeAlias { name, generics, ty } => {
                if !self.claim(spans, name, ("type", "tipe")) {
                    return;
                }
                let id = AliasId(self.d.aliases.len() as u32);
                let generics = generics.iter().map(|g| g.name.clone()).collect();
                self.d.aliases.push(AliasDecl { module: m, generics, ty });
                own.entry(name.name.clone()).or_default().alias = Some(id);
            }
            StmtKind::Extend(e) => {
                let id = ExtendId(self.d.extends.len() as u32);
                self.d.extends.push(ExtendDecl { module: m, ty: &e.ty });
                let mut seen: HashMap<Name, Span> = HashMap::default();
                for f in &e.methods {
                    if !is_std {
                        if let Some(first) = seen.insert(f.name.name.clone(), f.name.span) {
                            self.diags.push(dup(&f.name.name, ("method", "metode"), f.name.span, first));
                            continue;
                        }
                    }
                    let fid = self.func(m, is_std, FnOwner::Extend(id), f);
                    self.d.extend_methods.entry(f.name.name.clone()).or_default().push(fid);
                }
            }
            _ => {}
        }
    }

    fn func(&mut self, module: ModId, is_std: bool, owner: FnOwner, def: &'a FuncDef) -> FnId {
        // `cls` is not among the parameters: calls name the class.
        let mut is_static = has_mark(def, "static") || def.cls.is_some();
        if let (Some(why), true, false) = (never_called(&def.name.name), owner != FnOwner::None, is_std) {
            let n = &def.name.name;
            self.diags.push(
                Diag::error(def.name.span, format!("`{n}` does not work in WeaR: nothing calls it"), format!("`{n}` tidak berfungsi di WeaR: tidak ada yang memanggilnya"))
                    .help(why.0, why.1),
            );
            is_static = true;
        }
        let marks = Marks {
            getter: has_mark(def, "property"),
            setter: has_mark(def, "setter"),
            is_abstract: has_mark(def, "abstract"),
            cache: has_mark(def, "cache"),
            counted: has_mark(def, "counted"),
            called: called_mark(def),
        };
        if owner != FnOwner::None && !is_static && def.params.first().is_none_or(|p| &*p.name.name != "self") {
            self.diags.push(
                Diag::error(
                    def.name.span,
                    format!("method `{}` needs `self` as its first parameter", def.name.name),
                    format!("metode `{}` perlu `self` (`diri`) sebagai parameter pertama", def.name.name),
                )
                .help("write `@static` before it for a function without `self`", "tulis `@static` di atasnya untuk fungsi tanpa `self`"),
            );
            is_static = true;
        }
        let mut seen: HashMap<Name, Span> = HashMap::default();
        for p in &def.params {
            if let Some(first) = seen.insert(p.name.name.clone(), p.name.span) {
                self.diags.push(dup(&p.name.name, ("parameter", "parameter"), p.name.span, first));
            }
        }
        if let Some(i) = def.params.iter().position(|p| p.default.is_some()) {
            if let Some(p) = def.params[i..].iter().find(|p| p.default.is_none() && !p.star && !p.named) {
                self.diags.push(Diag::error(
                    p.name.span,
                    format!("parameter `{}` without a default follows one that has a default", p.name.name),
                    format!("parameter `{}` tanpa nilai bawaan berada setelah parameter yang punya nilai bawaan", p.name.name),
                ));
            }
        }
        self.d.cls_names.extend(def.cls.iter().map(|c| c.name.clone()));
        let id = FnId(self.d.fns.len() as u32);
        self.d.fns.push(FnDecl { module, owner, def, is_static, marks, is_std, nested: None });
        id
    }

    fn methods(&mut self, id: DeclId, is_std: bool, methods: &'a [Rc<FuncDef>]) {
        let module = self.d.types[id.0 as usize].module;
        for f in methods {
            let fid = self.func(module, is_std, FnOwner::Type(id), f);
            let name = self.d.fns[fid.ix()].key();
            let old = self.d.types[id.0 as usize].methods.get(&name).and_then(|v| v.first().copied());
            if let (Some(old), false) = (old, is_std) {
                let first = self.d.fns[old.ix()].def.name.span;
                self.diags.push(dup(&f.name.name, ("method", "metode"), f.name.span, first));
                continue;
            }
            let t = &mut self.d.types[id.0 as usize];
            t.methods.entry(name).or_default().push(fid);
            t.method_list.push(fid);
        }
    }

    fn class(&mut self, m: ModId, is_std: bool, c: &'a ClassDef) -> DeclId {
        let id = DeclId(self.d.types.len() as u32);
        let mut fields: Vec<FieldDecl<'a>> = vec![];
        let mut shared = vec![];
        let has_init = c.methods.iter().any(|m| &*m.name.name == "__init__");
        for f in &c.fields {
            let class_var = f.ty.as_ref().and_then(|t| match &t.kind {
                TypeExprKind::Name { path, args } if &*path[path.len() - 1].name == "ClassVar" => Some(args.first()),
                _ => None,
            });
            // `name: ClassVar[str]` only says that the classes below have such a variable.
            if class_var.is_some() && f.default.is_none() {
                continue;
            }
            // An annotated field without `__init__` is a parameter of the constructor. `Dog.legs` can
            // still tell its default if that is a literal.
            let is_literal = |e: &Expr| matches!(e.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None);
            let may = f.ty.is_none()
                || has_init
                || self.attrs.is_assigned(&c.name.name, &f.name.name)
                || !f.default.as_ref().is_some_and(is_literal);
            if let Some(value) = f.default.as_ref().filter(|_| class_var.is_some() || (may && self.attrs.is_shared(&c.name.name, &f.name.name))) {
                let ty = if class_var.is_some() { class_var.flatten() } else { f.ty.as_ref().filter(|t| !crate::decorate::is_any(t)) };
                shared.push((&f.name, ty, value, !self.attrs.is_assigned(&c.name.name, &f.name.name)));
                continue;
            }
            if let Some(first) = fields.iter().find(|g| g.name == f.name.name) {
                self.diags.push(dup(&f.name.name, ("field", "atribut"), f.name.span, first.span));
                continue;
            }
            fields.push(FieldDecl { name: f.name.name.clone(), ty: f.ty.as_ref().filter(|t| !crate::decorate::is_any(t)), default: f.default.as_ref(), span: f.name.span, late: false });
        }
        let mut consts = vec![];
        let own = c.consts.iter().map(|(name, ty, value)| (name, ty.as_ref(), value, true));
        let mut all: Vec<_> = own.chain(shared).collect();
        if all.iter().any(|(n, ..)| n.name.contains(crate::class_bodies::ONCE)) {
            // In the order of the program: `n = len(items)` comes after `items = [1]`.
            all.sort_by_key(|(_, _, value, _)| value.span.lo);
        }
        for (name, ty, value, is_const) in all {
            let g = GlobId(self.d.globals.len() as u32);
            self.d.globals.push(GlobDecl {
                module: m,
                name: format!("{}.{}", c.name.name, name.name).into(),
                span: name.span,
                is_const,
                ty,
                value: Some(value),
                assigned_in_funcs: !is_const || crate::nested::is_inner(c),
            });
            consts.push((name.name.clone(), g));
        }
        self.d.types.push(TypeDecl {
            kind: if c.is_struct { TypeKind::Struct } else { TypeKind::Class },
            module: m,
            name: c.name.name.clone(),
            span: c.name.span,
            generics: c.generics.iter().map(|g| g.name.clone()).collect(),
            base: c.base.as_ref(),
            more: &c.more,
            unsaid: &c.unsaid,
            direct: vec![],
            base_decl: None,
            line: vec![id],
            link: None,
            fields,
            defaults: vec![],
            consts,
            methods: HashMap::default(),
            implied: HashMap::default(),
            method_list: vec![],
            variants: &[],
            children: vec![],
            frozen: c.decorators.iter().any(|d| d.path() == "frozen"),
        });
        self.methods(id, is_std, &c.methods);
        for f in &c.methods {
            let clash = self.d.types[id.0 as usize].fields.iter().find(|g| g.name == f.name.name).map(|g| g.span);
            if let Some(first) = clash {
                self.diags.push(
                    Diag::error(
                        f.name.span,
                        format!("`{}` is both a field and a method", f.name.name),
                        format!("`{}` adalah atribut sekaligus metode", f.name.name),
                    )
                    .note(first, "the field", "atributnya"),
                );
            }
        }
        id
    }

    fn enumeration(&mut self, m: ModId, is_std: bool, e: &'a EnumDef) -> DeclId {
        let id = DeclId(self.d.types.len() as u32);
        let mut seen: HashMap<Name, Span> = HashMap::default();
        for v in &e.variants {
            if let Some(first) = seen.insert(v.name.name.clone(), v.name.span) {
                self.diags.push(dup(&v.name.name, ("variant", "varian"), v.name.span, first));
            }
        }
        self.d.types.push(TypeDecl {
            kind: TypeKind::Enum,
            module: m,
            name: e.name.name.clone(),
            span: e.name.span,
            generics: e.generics.iter().map(|g| g.name.clone()).collect(),
            base: None,
            more: &[],
            unsaid: &[],
            direct: vec![],
            base_decl: None,
            line: vec![id],
            link: None,
            fields: vec![],
            defaults: vec![],
            consts: vec![],
            methods: HashMap::default(),
            implied: HashMap::default(),
            method_list: vec![],
            variants: &e.variants,
            children: vec![],
            frozen: false,
        });
        self.methods(id, is_std, &e.methods);
        id
    }

    /// A base class of class `i`, or `None` after an error.
    fn base(&mut self, m: ModId, i: usize, base: &'a TypeExpr, direct: &HashMap<usize, Vec<usize>>) -> Option<(DeclId, &'a TypeExpr)> {
        let TypeExprKind::Name { path, .. } = &base.kind else {
            self.diags.push(Diag::error(base.span, "the base must be a class", "induknya harus berupa kelas"));
            return None;
        };
        let found = self.d.lookup_path(m, path).and_then(|e| e.ty);
        let name = path.iter().map(|p| &*p.name).collect::<Vec<_>>().join(".");
        let problem = match found {
            None if matches!(&*name, "dict" | "kamus" | "list" | "daftar" | "set" | "himpunan" | "str" | "teks" | "int" | "bulat" | "float" | "desimal" | "bool" | "tuple") => Some((
                format!("a class cannot inherit from `{name}`; keep a value of that type in a field"),
                format!("kelas tidak bisa mewarisi `{name}`; simpan nilai bertipe itu dalam field"),
            )),
            None => Some((format!("unknown class `{name}`"), format!("kelas `{name}` tidak dikenal"))),
            Some(b) if self.d.types[b.0 as usize].kind != TypeKind::Class => Some((
                format!("`{name}` is not a class; only classes can be inherited from"),
                format!("`{name}` bukan kelas; hanya kelas yang bisa diwarisi"),
            )),
            Some(b) if Some(b) == self.d.iter_class => Some((
                format!("a class cannot inherit from `{name}`; write a generator or a method `__next__`"),
                format!("kelas tidak bisa mewarisi `{name}`; tulis generator atau metode `__next__`"),
            )),
            Some(_) if self.d.types[i].kind != TypeKind::Class => Some((
                "a struct cannot inherit; use a class".to_string(),
                "struct tidak bisa mewarisi; gunakan kelas".to_string(),
            )),
            Some(b) => {
                let mut above = vec![b.0 as usize];
                let mut at = 0;
                while let Some(u) = above.get(at).copied().filter(|u| *u != i) {
                    let next: Vec<_> = direct.get(&u).into_iter().flatten().filter(|n| !above.contains(n)).copied().collect();
                    above.extend(next);
                    at += 1;
                }
                let name = &self.d.types[i].name;
                (at < above.len()).then(|| (format!("class `{name}` inherits from itself"), format!("kelas `{name}` mewarisi dirinya sendiri")))
            }
        };
        let Some((en, id)) = problem else { return found.map(|b| (b, base)) };
        let mut d = Diag::error(base.span, en, id);
        if found.is_none() {
            let own = &self.d.types[i].name;
            d = match &*path[path.len() - 1].name {
                "Enum" | "IntEnum" | "StrEnum" => d.help(format!("write `enum {own}:` with one variant per line"), format!("tulis `enum {own}:` dengan satu varian per baris")),
                "NamedTuple" => d.help(format!("write `struct {own}:`"), format!("tulis `struct {own}:`")),
                "TypedDict" => d.help(
                    format!("make `{own}` a data class and write `x.name` instead of `x[\"name\"]`"),
                    format!("jadikan `{own}` data class dan tulis `x.nama`, bukan `x[\"nama\"]`"),
                ),
                n => match scan::best_match(n, self.d.visible_names(m).iter().map(|n| &**n)) {
                    Some(b) if b != n => d.help(format!("did you mean `{b}`?"), format!("maksud Anda `{b}`?")),
                    _ => d,
                },
            };
        }
        if found.is_some_and(|b| self.d.types[b.0 as usize].consts.iter().any(|c| &*c.0 == "_fields")) {
            d = d.help(
                "a NamedTuple is a plain value; to add fields or methods, make both a `@dataclass(frozen=True)`",
                "NamedTuple adalah nilai biasa; untuk menambah field atau metode, jadikan keduanya `@dataclass(frozen=True)`",
            );
        }
        self.diags.push(d);
        None
    }

    /// Finds the base classes and adds the fields that methods introduce.
    fn bases(&mut self, m: ModId) {
        let mut ids: Vec<usize> = (0..self.d.types.len()).filter(|&i| self.d.types[i].module == m).collect();
        // Direct bases of this module by position, to name the first class of a cycle.
        let written = |t: &TypeDecl<'a>| -> Vec<&'a TypeExpr> { t.base.into_iter().chain(t.more).collect() };
        let mut direct: HashMap<usize, Vec<usize>> = HashMap::default();
        for &i in &ids {
            for b in written(&self.d.types[i]) {
                if let TypeExprKind::Name { path, .. } = &b.kind {
                    direct.entry(i).or_default().extend(self.d.lookup_path(m, path).and_then(|e| e.ty).map(|t| t.0 as usize));
                }
            }
        }
        for &i in &ids {
            let bases = written(&self.d.types[i]);
            let found: Vec<_> = bases.into_iter().filter_map(|b| self.base(m, i, b, &direct)).collect();
            self.d.types[i].base = found.first().map(|f| f.1);
            self.d.types[i].direct = found;
        }
        // A class comes after those it inherits from.
        let mut done: HashSet<usize> = HashSet::default();
        let mut todo: Vec<(usize, bool)> = ids.iter().rev().map(|i| (*i, false)).collect();
        while let Some((i, ready)) = todo.pop() {
            if done.contains(&i) {
                continue;
            }
            let bases: Vec<DeclId> = self.d.types[i].direct.iter().map(|b| b.0).collect();
            let waits: Vec<_> = bases.iter().map(|b| b.0 as usize).filter(|b| self.d.types[*b].module == m && !done.contains(b)).collect();
            if !waits.is_empty() && !ready {
                todo.push((i, true));
                todo.extend(waits.into_iter().map(|b| (b, false)));
                continue;
            }
            done.insert(i);
            if !bases.is_empty() {
                let links = self.d.inherit(DeclId(i as u32), &bases, self.d.types[i].span, self.diags);
                ids.extend(links.into_iter().map(|l| l.0 as usize));
            }
        }
        // Fields introduced in `__init__`, unless the class or a base already has them.
        for &i in &ids {
            let inits = self.d.types[i].methods.get("__init__").cloned().unwrap_or_default();
            let mut found = vec![];
            for f in inits {
                scan::init_fields(&self.d.fns[f.ix()].def.body, &mut found);
            }
            // `self.size = n` runs the setter of a property, whose assignments count instead.
            let mut at = 0;
            while at < found.len() {
                let setter = self.d.find_method(DeclId(i as u32), &setter_name(&found[at].0)).map(|(_, fs)| fs[0]);
                match setter {
                    Some(f) => {
                        found.remove(at);
                        scan::init_fields(&self.d.fns[f.ix()].def.body, &mut found);
                    }
                    None => at += 1,
                }
            }
            for (name, span, ty) in found {
                if !self.d.has_field(DeclId(i as u32), &name) {
                    self.d.types[i].fields.push(FieldDecl { name, ty, default: None, span, late: false });
                }
            }
        }
        // `self.reset()` in `__init__` introduces the fields that `reset` assigns.
        for &i in &ids {
            let d = DeclId(i as u32);
            if self.d.types[i].kind != TypeKind::Class {
                continue;
            }
            let mut seen: Vec<FnId> = vec![];
            let mut open: Vec<(DeclId, Name)> = vec![(d, "__init__".into())];
            while let Some((from, name)) = open.pop() {
                let Some((owner, fs)) = self.d.find_method(from, &name).map(|(o, fs)| (o, fs.to_vec())) else { continue };
                for f in fs {
                    if seen.contains(&f) || self.d.fns[f.ix()].is_std {
                        continue;
                    }
                    seen.push(f);
                    let def = self.d.fns[f.ix()].def;
                    let mut found = vec![];
                    if &*name != "__init__" {
                        scan::init_fields(&def.body, &mut found);
                    }
                    for (name, span, ty) in found {
                        if !self.d.has_field(owner, &name) && self.d.find_method(owner, &setter_name(&name)).is_none() {
                            self.d.types[owner.0 as usize].fields.push(FieldDecl { name, ty, default: None, span, late: false });
                        }
                    }
                    let mut calls = vec![];
                    scan::self_calls(&def.body, &mut calls);
                    let base = self.d.ty(owner).base_decl;
                    open.extend(calls.into_iter().filter_map(|(n, above)| Some((if above { base? } else { d }, n))));
                }
            }
        }
        if let Some(outside) = self.outside {
            crate::late_fields::add(&mut self.d, self.l, &ids, outside);
        }
        for &i in &ids {
            let Some(base) = self.d.types[i].base_decl else { continue };
            let all = std::mem::take(&mut self.d.types[i].fields);
            let (again, own): (Vec<_>, Vec<_>) = all.into_iter().partition(|f| self.d.has_field(base, &f.name));
            // `legs: int = 2` may repeat the type to give another default.
            let (clashes, defaults): (Vec<_>, Vec<_>) = again.into_iter().partition(|f| {
                let old = std::iter::successors(Some(base), |d| self.d.ty(*d).base_decl)
                    .find_map(|d| self.d.ty(d).fields.iter().find(|g| g.name == f.name));
                matches!((f.ty, old.and_then(|g| g.ty)), (Some(new), Some(old)) if !same_type(new, old))
            });
            self.d.types[i].fields = own;
            self.d.types[i].defaults = defaults;
            for FieldDecl { name, span, .. } in clashes {
                self.diags.push(Diag::error(
                    span,
                    format!("field `{name}` has another type in a base class"),
                    format!("atribut `{name}` bertipe lain di kelas induk"),
                ));
            }
        }
    }
}

/// Both are written in the same way.
/// Special methods of Python that WeaR never calls, with the way to do it here.
fn never_called(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "__new__" => (
            "`__init__` makes the object; for one object that everybody shares, write a function with `@cache` that returns it",
            "`__init__` yang membuat objek; untuk satu objek yang dipakai bersama, tulis fungsi dengan `@cache` yang mengembalikannya",
        ),
        "__delattr__" => (
            "an object keeps its fields as long as it lives; set the field to None instead",
            "objek menyimpan semua atributnya selama ia hidup; isi atributnya dengan None saja",
        ),
        "__getattribute__" => (
            "write `__getattr__(self, name)`, which is called for names that the class does not have, or a property for each name",
            "tulis `__getattr__(self, name)`, yang dipanggil untuk nama yang tidak dimiliki kelas, atau satu properti untuk tiap nama",
        ),
        "__get__" | "__set__" | "__delete__" | "__set_name__" => (
            "objects that act as fields of another class do not exist; write a property with `@property` and `@name.setter`",
            "objek yang bertindak sebagai field kelas lain tidak ada; tulis properti dengan `@property` dan `@nama.setter`",
        ),
        "__class_getitem__" => (
            "write a class with a type parameter: `class Box(Generic[T]):` or `class Box[T]:`",
            "tulis kelas dengan parameter tipe: `class Box(Generic[T]):` atau `class Box[T]:`",
        ),
        "__instancecheck__" | "__subclasscheck__" | "__subclasshook__" | "__prepare__" => (
            "`isinstance` knows the classes of the program; write a function that tests the value",
            "`isinstance` mengenal kelas-kelas di program; tulis fungsi yang memeriksa nilainya",
        ),
        _ => return None,
    })
}

fn same_type(a: &TypeExpr, b: &TypeExpr) -> bool {
    let all = |x: &[TypeExpr], y: &[TypeExpr]| x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same_type(a, b));
    match (&a.kind, &b.kind) {
        (TypeExprKind::Name { path: p, args: x }, TypeExprKind::Name { path: q, args: y }) => p.last().map(|n| &n.name) == q.last().map(|n| &n.name) && all(x, y),
        (TypeExprKind::Optional(a), TypeExprKind::Optional(b)) | (TypeExprKind::Weak(a), TypeExprKind::Weak(b)) => same_type(a, b),
        (TypeExprKind::Tuple(x), TypeExprKind::Tuple(y)) => all(x, y),
        (TypeExprKind::Func { params: x, ret: r }, TypeExprKind::Func { params: y, ret: s }) => {
            all(x, y) && r.is_some() == s.is_some() && r.iter().zip(s).all(|(a, b)| same_type(a, b))
        }
        _ => false,
    }
}

impl<'a> Decls<'a> {
    pub fn ty(&self, d: DeclId) -> &TypeDecl<'a> {
        &self.types[d.0 as usize]
    }
    pub fn func(&self, f: FnId) -> &FnDecl<'a> {
        &self.fns[f.ix()]
    }

    /// The class at or above `d` that gives the field another default than its declaration.
    pub fn new_default(&self, d: DeclId, name: &str) -> Option<(DeclId, &'a Expr)> {
        let mut at = Some(d);
        while let Some(d) = at {
            if let Some(e) = self.ty(d).defaults.iter().find(|f| &*f.name == name).and_then(|f| f.default) {
                return Some((d, e));
            }
            at = self.ty(d).base_decl;
        }
        None
    }

    /// The method `name` of the class itself, or one that all its subclasses have.
    pub fn own_method(&self, d: DeclId, name: &str) -> Option<FnId> {
        let t = self.ty(d);
        t.methods.get(name).map(|fs| fs[0]).or_else(|| t.implied.get(name).copied())
    }

    /// A subclass, direct or not, for which `f` holds.
    pub fn subclass_with(&self, d: DeclId, f: impl Fn(&TypeDecl) -> bool) -> Option<DeclId> {
        let mut todo = self.ty(d).children.clone();
        while let Some(c) = todo.pop() {
            if f(self.ty(c)) {
                return Some(c);
            }
            todo.extend(&self.ty(c).children);
        }
        None
    }

    pub fn has_field(&self, d: DeclId, name: &str) -> bool {
        let mut at = Some(d);
        while let Some(d) = at {
            if self.ty(d).fields.iter().any(|f| &*f.name == name) {
                return true;
            }
            at = self.ty(d).base_decl;
        }
        false
    }

    /// Looks `name` up in the module, then in the prelude.
    pub fn lookup(&self, m: ModId, name: &(impl AsName + ?Sized)) -> Option<Cow<'_, Entry>> {
        let name = name.as_name();
        let own = self.scopes.get(m.0 as usize).and_then(|s| s.get(&name));
        let general = self.scopes[PRELUDE.0 as usize].get(&name).filter(|_| m != PRELUDE);
        let found = match (own, general) {
            // The module only has a variable (or module) of that name: functions still come
            // from the prelude.
            (Some(own), Some(p)) if !own.is_callable() => {
                Some(Cow::Owned(Entry { funcs: p.funcs.clone(), ty: p.ty, ext: p.ext, builtin: p.builtin, ..own.clone() }))
            }
            (Some(own), _) => Some(Cow::Borrowed(own)),
            // `__redirected`: variables that the library shares.
            (None, Some(p)) if p.var.is_some() && !name.starts_with("__") || p.module.is_some() || p.package.is_some() => {
                Some(Cow::Owned(Entry { var: p.var.filter(|_| name.starts_with("__")), module: None, package: None, ..p.clone() }))
            }
            (None, Some(p)) => Some(Cow::Borrowed(p)),
            (None, None) => None,
        };
        match found {
            Some(e) if e.is_callable() => Some(e),
            Some(mut e) => {
                if let Some(b) = self.builtins.get(&name) {
                    e.to_mut().builtin = b.builtin;
                }
                Some(e)
            }
            None => self.builtins.get(&name).map(Cow::Borrowed),
        }
    }

    /// `_Node` in the body of the class `d` or of one above it, see `inner_classes.rs`.
    pub fn inner_class(&self, d: DeclId, name: &str) -> Option<Entry> {
        let line = std::iter::successors(Some(d), |c| self.ty(*c).base_decl).take(self.types.len());
        line.into_iter().find_map(|c| self.own_inner(c, name)).cloned()
    }

    fn own_inner(&self, d: DeclId, name: &str) -> Option<&Entry> {
        let t = self.ty(d);
        self.scopes[t.module.0 as usize].get(&*[&t.name, ".", name].concat())
    }

    /// A class below `d` with a class `name` of its own.
    pub fn replaces_inner(&self, d: DeclId, name: &str) -> Option<DeclId> {
        let mut todo = self.ty(d).children.clone();
        while let Some(c) = todo.pop() {
            if self.own_inner(c, name).is_some() {
                return Some(c);
            }
            todo.extend(&self.ty(c).children);
        }
        None
    }

    pub fn lookup_path(&self, m: ModId, path: &[Ident]) -> Option<Cow<'_, Entry>> {
        let mut e = self.lookup(m, &path[0].name)?;
        for p in &path[1..] {
            e = Cow::Owned(e.member(self, &p.name)?);
        }
        Some(e)
    }

    /// The method `name` of a class or one of its bases, and the class that declares it.
    pub fn find_method(&self, d: DeclId, name: &str) -> Option<(DeclId, &[FnId])> {
        let mut at = Some(d);
        while let Some(d) = at {
            if let Some(fs) = self.ty(d).methods.get(name) {
                return Some((d, fs));
            }
            at = self.ty(d).base_decl;
        }
        None
    }

    /// The class or one it is derived from has this method or field.
    pub fn has_member(&self, d: DeclId, name: &str) -> bool {
        let mut at = Some(d);
        while let Some(t) = at.map(|d| self.ty(d)) {
            if t.methods.contains_key(name) || t.fields.iter().any(|f| &*f.name == name) {
                return true;
            }
            at = t.base_decl;
        }
        false
    }

    /// Names visible in a module, for suggestions.
    pub fn visible_names(&self, m: ModId) -> Vec<Name> {
        let mut v: Vec<Name> = self.scopes[m.0 as usize].keys().cloned().collect();
        v.extend(self.scopes[PRELUDE.0 as usize].keys().filter(|k| !k.starts_with('_')).cloned());
        v.extend(BUILTINS.iter().map(|b| Name::from(b.0)));
        v
    }
}

/// What to write for a name of a Python module that WeaR has no use for.
pub fn instead(module: &str, name: &str) -> Option<(&'static str, &'static str)> {
    Some(match (module, name) {
        ("collections", "namedtuple") => (
            "write a class with the types of the fields: `class Point(NamedTuple):` and below it `x: int`, `y: int`",
            "tulis kelas dengan tipe field-nya: `class Point(NamedTuple):` lalu di bawahnya `x: int`, `y: int`",
        ),
        ("collections", "UserString") => (
            "write a class that keeps the text in a field",
            "tulis kelas yang menyimpan teks di sebuah field",
        ),
        ("functools", "singledispatchmethod") => (
            "write one function that asks for the type: `if x is int:`",
            "tulis satu fungsi yang menanyakan tipenya: `if x is int:`",
        ),
        ("functools", "partialmethod") => {
            ("write a method that calls the other one", "tulis metode yang memanggil metode lainnya")
        }
        (
            "threading",
            "Thread" | "Timer" | "Event" | "Condition" | "Semaphore" | "BoundedSemaphore" | "Barrier" | "local" | "current_thread"
            | "main_thread" | "active_count" | "enumerate" | "get_ident" | "get_native_id",
        ) => (
            "a program has one thread: use `multiprocessing` or `concurrent.futures` to work on several cores, and `asyncio` for tasks that wait",
            "program punya satu thread: pakai `multiprocessing` atau `concurrent.futures` untuk bekerja di beberapa core, dan `asyncio` untuk tugas yang menunggu",
        ),
        (
            "multiprocessing",
            "Value" | "Array" | "RawValue" | "RawArray" | "Manager" | "managers" | "shared_memory" | "sharedctypes" | "JoinableQueue"
            | "Semaphore" | "BoundedSemaphore" | "Event" | "Condition" | "Barrier",
        ) => (
            "processes share nothing: return the result from `Pool.map`, or send it through a `Queue` or a `Pipe`",
            "proses tidak berbagi apa pun: kembalikan hasilnya dari `Pool.map`, atau kirim lewat `Queue` atau `Pipe`",
        ),
        ("concurrent.futures", "Executor") => (
            "write the type that you use: `ProcessPoolExecutor` or `ThreadPoolExecutor`",
            "tulis tipe yang Anda pakai: `ProcessPoolExecutor` atau `ThreadPoolExecutor`",
        ),
        ("multiprocessing", "get_context") => (
            "there is one kind of process: call `multiprocessing.Pool(...)` or `multiprocessing.Process(...)`",
            "hanya ada satu jenis proses: panggil `multiprocessing.Pool(...)` atau `multiprocessing.Process(...)`",
        ),
        _ => return None,
    })
}
