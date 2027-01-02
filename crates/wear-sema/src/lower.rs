//! Checked code to IR. Starts at the top-level code and the exports and follows the calls, so only
//! what is used is compiled. Runs after checking, when every type is known.

use crate::check::{Checker, InstKey, InstKind, LamState, Op, VarInfo};
use crate::decls::{ExtId, GlobId, TypeKind};
use crate::raising::{self, Kinds, Raising};
use crate::scan::Name;
use crate::tir::*;
use crate::ty::*;
use crate::uses::{self, LamBodies, Uses};
use crate::views::{Access, Views};
use std::collections::hash_map::Entry;
use std::collections::VecDeque;
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_ir::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

/// Functions the compiler writes itself, one per type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Syn {
    Eq,
    Lt,
    Hash,
    Str,
    Repr,
    /// `hash` of a dict key: any `__hash__` result brought into the range the runtime expects.
    KeyHash,
    KeyEq,
}

pub struct SlotInfo {
    pub class: Ty,
    pub method: Name,
    pub params: Vec<Ty>,
    pub ret: TypeId,
    /// The method for which the slot was made.
    pub first: FuncId,
}

/// The function being written.
struct FnState {
    lam: Option<LamId>,
    locals: Vec<Local>,
    map: HashMap<VarId, LocalId>,
    captures: Vec<LocalId>,
    /// What stops the program elsewhere but raises an error at this place.
    raises: Kinds,
    /// The object of an `async` function; `generators` gives it its value.
    object: Option<Expr>,
}

/// The checked instance whose code is being translated.
pub struct Source<'a> {
    vars: Rc<Vec<VarInfo<'a>>>,
    uses: Rc<Uses>,
    lam_funcs: HashMap<LamId, FuncId>,
    /// Called before the end of the program.
    before_exit: Vec<InstId>,
    /// `self` of a method that never gets another value.
    pub own: Option<VarId>,
}

pub struct Lower<'c, 'a> {
    pub c: &'c mut Checker<'a>,
    pub types: TypeTable,
    pub classes: Vec<Class>,
    pub structs: Vec<Struct>,
    pub enums: Vec<Enum>,
    pub globals: Vec<Global>,
    pub funcs: Vec<Func>,
    pub externs: Vec<Extern>,
    pub slots: Vec<SlotInfo>,
    /// Checker type of every class.
    pub class_ty: Vec<Ty>,
    /// Classes of which objects are created.
    pub made: Vec<ClassId>,
    is_made: HashSet<ClassId>,
    /// The same as types of the checker; all of them are known before anything is translated.
    constructed: HashSet<Ty>,
    pub glob_ids: HashMap<GlobId, GlobalId>,
    pub synth: HashMap<(Syn, Ty), FuncId>,
    /// Texts of classes are written last, when all subclasses are known.
    pub class_texts: Vec<(Syn, Ty, FuncId)>,
    pub diags: Vec<Diag>,
    /// Functions with `yield`, and the functions that stand for the next step of an `iter[T]`.
    pub generators: Vec<FuncId>,
    pub steppers: Vec<(ClassId, FuncId)>,
    /// Functions with `async`, with the variable that stands for the object made of them.
    pub coroutines: HashMap<FuncId, LocalId>,
    /// Checker type of every IR type, for functions written by the compiler.
    ty_of: HashMap<TypeId, Ty>,
    pub views: Views,
    /// The IR types of the checker types that have no variables, by number. `NO_TYPE`: nothing asked for it yet.
    ids: Vec<TypeId>,
    /// The same for those in which a variable has stayed open.
    open_ids: HashMap<Ty, TypeId>,
    class_ids: HashMap<Ty, ClassId>,
    struct_ids: HashMap<Ty, StructId>,
    enum_ids: HashMap<Ty, EnumId>,
    canon: Vec<InstId>,
    func_ids: HashMap<InstId, FuncId>,
    queue: VecDeque<(InstId, FuncId)>,
    ext_ids: HashMap<ExtId, ExternId>,
    slot_ids: HashMap<((TypeId, Ty), Name, Vec<TypeId>), SlotId>,
    lams: LamBodies,
    changes: HashSet<InstId>,
    pub src: Source<'a>,
    fns: Vec<FnState>,
    raising: Raising,
}

const POP_RANGE: &str = "pop index out of range";
const NO_TYPE: TypeId = TypeId(u32::MAX);
const INT_T: TypeId = TypeTable::INT;
const BOOL_T: TypeId = TypeTable::BOOL;
const STR_T: TypeId = TypeTable::STR;
const UNIT_T: TypeId = TypeTable::UNIT;

pub fn ex(kind: ExprKind, ty: TypeId, span: Span) -> Expr {
    Expr { kind, ty, span }
}
pub fn st(kind: StmtKind, span: Span) -> Stmt {
    Stmt { kind, span }
}
/// A step that hands out `e`; `inner` is what an optional of the type `step` holds.
fn step_of(e: Expr, inner: TypeId, step: TypeId) -> Expr {
    let span = e.span;
    let e = if e.ty == inner { e } else { ex(ExprKind::TupleLit(vec![e]), inner, span) };
    ex(ExprKind::Some(Box::new(e)), step, span)
}

pub fn bi(b: Builtin, args: Vec<Expr>, ty: TypeId, span: Span) -> Expr {
    ex(ExprKind::Builtin(b, args), ty, span)
}
pub fn text(s: &str, span: Span) -> Expr {
    ex(ExprKind::Str(s.into()), STR_T, span)
}
fn boolean(b: bool, span: Span) -> Expr {
    ex(ExprKind::Bool(b), BOOL_T, span)
}
fn not(e: Expr) -> Expr {
    let span = e.span;
    match e.kind {
        ExprKind::Bool(b) => boolean(!b, span),
        ExprKind::Unary(UnOp::Not, a) => *a,
        _ => ex(ExprKind::Unary(UnOp::Not, Box::new(e)), BOOL_T, span),
    }
}

/// Joins string parts: neighbouring literals become one, nested joins are flattened.
pub fn concat(parts: Vec<Expr>, span: Span) -> Expr {
    fn add(e: Expr, out: &mut Vec<Expr>) {
        match e.kind {
            ExprKind::Str(s) => {
                if s.is_empty() {
                    return;
                }
                if let Some(Expr { kind: ExprKind::Str(old), .. }) = out.last_mut() {
                    *old = format!("{old}{s}").into();
                    return;
                }
                out.push(Expr { kind: ExprKind::Str(s), ..e });
            }
            ExprKind::Builtin(Builtin::StrConcat, xs) => xs.into_iter().for_each(|x| add(x, out)),
            _ => out.push(e),
        }
    }
    let mut out = vec![];
    parts.into_iter().for_each(|p| add(p, &mut out));
    match out.len() {
        0 => text("", span),
        1 => out.remove(0),
        _ => bi(Builtin::StrConcat, out, STR_T, span),
    }
}

/// Evaluating it twice, or not at all, makes no difference.
fn is_simple(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::None
        | ExprKind::Local(_)
        | ExprKind::FuncRef(_)
        | ExprKind::CurrentClosure => true,
        ExprKind::Upcast(a) | ExprKind::Downcast(a) | ExprKind::Cast(a) | ExprKind::Unwrap { expr: a, checked: false } => is_simple(a),
        _ => false,
    }
}

/// Reading it again, with nothing done in between, gives the same and costs next to nothing.
fn is_path(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Local(_) | ExprKind::Global(_) => true,
        ExprKind::Field(a, _) | ExprKind::TupleField(a, _) | ExprKind::Downcast(a) | ExprKind::Unwrap { expr: a, checked: false } => is_path(a),
        ExprKind::Index { list, index, .. } => is_path(list) && is_simple(index),
        _ => false,
    }
}

/// Evaluating the expression can do something that is visible elsewhere. Panics do not count.
fn runs_code(e: &TExpr) -> bool {
    let mut found = matches!(
        &e.kind,
        TK::Call(..) | TK::CallMethod(..) | TK::CallClosure(..) | TK::CallExtern(..) | TK::Builtin(..) | TK::Block(..) | TK::Print(..)
    );
    each_part(e, &mut |x| found = found || runs_code(x));
    found
}

impl<'c, 'a> Lower<'c, 'a> {
    pub fn new(c: &'c mut Checker<'a>) -> Self {
        // Instances whose types turned out to be the same are one function.
        let mut canon: Vec<InstId> = Vec::with_capacity(c.insts.len());
        // Those that differ from the first one with the same arguments only in the result.
        let mut others: HashMap<(Rc<InstKey>, Ty), InstId> = HashMap::default();
        c.keys.clear();
        for i in 0..c.insts.len() {
            let id = InstId(i as u32);
            let Some(mut k) = c.insts[i].key.clone() else {
                canon.push(id);
                continue;
            };
            let same = |t: &Ty| c.t.is_plain(*t);
            if !k.self_ty.iter().chain(&k.generics).chain(&k.params).all(same) || k.init.is_some_and(|i| canon[i.ix()] != i) {
                let k = Rc::make_mut(&mut k);
                k.init = k.init.map(|i| canon[i.ix()]);
                k.self_ty.iter_mut().chain(&mut k.generics).chain(&mut k.params).for_each(|t| *t = c.t.zonk(*t));
            }
            let ret = c.t.zonk(c.insts[i].ret);
            let first = match c.keys.entry(k) {
                Entry::Vacant(e) => *e.insert(id),
                Entry::Occupied(e) => {
                    let first = *e.get();
                    if c.t.zonk(c.insts[first.ix()].ret) == ret { first } else { *others.entry((e.key().clone(), ret)).or_insert(id) }
                }
            };
            canon.push(first);
        }
        // One of them may leave out loops, because its list stays empty.
        let mut whole: HashMap<InstId, InstId> = HashMap::default();
        for (i, first) in canon.iter().enumerate() {
            if c.insts[first.ix()].idle && !c.insts[i].idle {
                whole.entry(*first).or_insert(InstId(i as u32));
            }
        }
        for id in canon.iter_mut().chain(c.keys.values_mut()) {
            *id = whole.get(id).copied().unwrap_or(*id);
        }
        let lams = uses::take_lambdas(c);
        let changes = uses::self_changes(c, &lams);
        let raising = raising::analyse(c, &lams, &canon);
        let views = Views::new(&c.d);
        let constructed = c.constructed.all().iter().map(|t| c.t.zonk(*t)).collect();
        Lower {
            c,
            types: TypeTable::new(),
            classes: vec![],
            structs: vec![],
            enums: vec![],
            globals: vec![],
            funcs: vec![],
            externs: vec![],
            slots: vec![],
            class_ty: vec![],
            made: vec![],
            is_made: HashSet::default(),
            constructed,
            glob_ids: HashMap::default(),
            synth: HashMap::default(),
            class_texts: vec![],
            diags: vec![],
            generators: vec![],
            steppers: vec![],
            coroutines: HashMap::default(),
            ty_of: HashMap::default(),
            views,
            ids: vec![],
            open_ids: HashMap::default(),
            class_ids: HashMap::default(),
            struct_ids: HashMap::default(),
            enum_ids: HashMap::default(),
            canon,
            func_ids: HashMap::default(),
            queue: VecDeque::new(),
            ext_ids: HashMap::default(),
            slot_ids: HashMap::default(),
            lams,
            changes,
            src: Source { vars: Rc::default(), uses: Rc::default(), lam_funcs: HashMap::default(), before_exit: vec![], own: None },
            fns: vec![],
            raising,
        }
    }

    fn bug(&mut self, span: Span, what: &str) {
        self.diags.push(Diag::error(
            span,
            format!("internal compiler error: {what}"),
            format!("kesalahan internal kompilator: {what}"),
        ));
    }

    // --------------------------------------------------------------- types

    #[inline]
    pub fn ty(&mut self, t: Ty) -> TypeId {
        match self.ids.get(t.0 as usize) {
            Some(&id) if id != NO_TYPE => id,
            _ => self.ty_of_checker(t),
        }
    }

    fn ty_of_checker(&mut self, t: Ty) -> TypeId {
        let t = self.c.t.zonk(t);
        let known = self.ids.get(t.0 as usize).filter(|id| **id != NO_TYPE).or_else(|| self.open_ids.get(&t));
        if let Some(&id) = known {
            return id;
        }
        let id = match self.c.t.get(t) {
            TyK::Error | TyK::Var(_) => INT_T,
            TyK::Never | TyK::Unit => UNIT_T,
            TyK::NoneT => self.types.intern(Type::Optional(INT_T)),
            TyK::Bool => BOOL_T,
            TyK::Int(k) => self.types.intern(Type::Int(k)),
            TyK::Float(k) => self.types.intern(Type::Float(k)),
            TyK::Str => STR_T,
            TyK::Ptr => self.types.intern(Type::Ptr),
            TyK::JsVal => self.types.intern(Type::JsVal),
            TyK::List(a) => {
                let a = self.ty(a);
                self.types.intern(Type::List(a))
            }
            TyK::Set(a) => {
                let a = self.ty(a);
                self.types.intern(Type::Set(a))
            }
            TyK::Dict(a, b) => {
                let (a, b) = (self.ty(a), self.ty(b));
                self.types.intern(Type::Dict(a, b))
            }
            TyK::Named(_, ts) if ts.is_empty() => BOOL_T,
            TyK::Tuple(ts) | TyK::Named(_, ts) => {
                let ts = ts.iter().map(|t| self.ty(*t)).collect();
                self.types.intern(Type::Tuple(ts))
            }
            TyK::Optional(a) => {
                let a = self.ty(a);
                self.types.intern(Type::Optional(a))
            }
            TyK::Step(a) => {
                // An element that may be none itself is told apart by a tuple around it.
                let mut a = self.ty(a);
                if matches!(self.types.get(a), Type::Optional(_)) {
                    a = self.types.intern(Type::Tuple(vec![a]));
                }
                self.types.intern(Type::Optional(a))
            }
            TyK::Func(ps, r) => {
                let params = ps.iter().map(|t| self.ty(*t)).collect();
                let ret = self.ty(r);
                self.types.intern(Type::Func { params, ret })
            }
            TyK::Weak(c) => {
                let c = self.c.t.zonk(c);
                let c = self.view(c);
                let w = self.types.intern(Type::Weak(c));
                self.types.intern(Type::Optional(w))
            }
            TyK::Nom(d, _) => match self.c.d.ty(d).kind {
                TypeKind::Class => {
                    let c = self.view(t);
                    self.types.intern(Type::Class(c))
                }
                TypeKind::Struct => {
                    let s = self.strukt(t);
                    self.types.intern(Type::Struct(s))
                }
                TypeKind::Enum => {
                    let e = self.enumeration(t);
                    self.types.intern(Type::Enum(e))
                }
            },
        };
        if self.c.t.is_plain(t) {
            if self.ids.len() <= t.0 as usize {
                self.ids.resize((t.0 as usize + 1).max(self.ids.len() * 2), NO_TYPE);
            }
            self.ids[t.0 as usize] = id;
        } else {
            self.open_ids.insert(t, id);
        }
        // `**(times: int)` is `(int,)` here, but only the latter can be a key or be compared.
        if !matches!(self.c.t.kind_ref(t), TyK::Named(..)) {
            self.ty_of.entry(id).or_insert(t);
        }
        id
    }

    fn fields(&mut self, t: Ty) -> Vec<Field> {
        let fields = self.c.fields(t);
        fields.into_iter().map(|(n, t)| Field { name: n.to_string(), ty: self.ty(t) }).collect()
    }

    /// The program makes objects of the class.
    fn makes(&mut self, c: ClassId) {
        if self.is_made.insert(c) {
            self.made.push(c);
        }
    }

    pub fn class(&mut self, t: Ty) -> ClassId {
        if let Some(&c) = self.class_ids.get(&t) {
            return c;
        }
        let base = self.base_class(t);
        if let Some(&c) = self.class_ids.get(&t) {
            return c;
        }
        let id = ClassId(self.classes.len() as u32);
        self.class_ids.insert(t, id);
        self.class_ty.push(t);
        let stop = matches!(self.c.t.kind_ref(t), TyK::Nom(d, _) if self.c.d.stop_classes.is_some_and(|c| c[1] == *d));
        let name = if stop { "StopIteration".into() } else { self.c.show(t) };
        self.classes.push(Class { name, symbol: String::new(), base, fields: vec![], vtable: vec![], del: None });
        let fields = self.fields(t);
        self.classes[id.0 as usize].fields = fields;
        id
    }

    fn strukt(&mut self, t: Ty) -> StructId {
        if let Some(&c) = self.struct_ids.get(&t) {
            return c;
        }
        let id = StructId(self.structs.len() as u32);
        self.struct_ids.insert(t, id);
        self.structs.push(Struct { name: self.c.show(t), symbol: String::new(), fields: vec![] });
        let fields = self.fields(t);
        self.structs[id.0 as usize].fields = fields;
        id
    }

    fn enumeration(&mut self, t: Ty) -> EnumId {
        if let Some(&c) = self.enum_ids.get(&t) {
            return c;
        }
        let id = EnumId(self.enums.len() as u32);
        self.enum_ids.insert(t, id);
        self.enums.push(Enum { name: self.c.show(t), symbol: String::new(), variants: vec![] });
        let &TyK::Nom(d, _) = self.c.t.kind_ref(t) else { return id };
        let defs = self.c.d.ty(d).variants;
        let mut variants = vec![];
        for (i, v) in defs.iter().enumerate() {
            let types = self.c.variant_fields(t, i);
            let mut fields = vec![];
            for (k, (f, t)) in v.fields.iter().zip(types).enumerate() {
                let name = f.0.as_ref().map_or_else(|| format!("_{k}"), |n| n.name.to_string());
                fields.push(Field { name, ty: self.ty(t) });
            }
            variants.push(Variant { name: v.name.name.to_string(), fields });
        }
        self.enums[id.0 as usize].variants = variants;
        id
    }

    /// All checker types that are this type in the IR.
    pub fn checker_types(&self, id: TypeId) -> Vec<Ty> {
        let plain = self.ids.iter().enumerate().filter(|(_, i)| **i == id).map(|(t, _)| Ty(t as u32));
        plain.chain(self.open_ids.iter().filter(|x| *x.1 == id).map(|x| *x.0)).collect()
    }

    pub fn checker_type(&self, t: TypeId) -> Option<Ty> {
        self.ty_of.get(&t).copied()
    }

    pub fn is_class(&self, t: TypeId) -> bool {
        matches!(self.types.get(t), Type::Class(_))
    }

    /// Value a variable of this type starts with, unless the type has none.
    pub fn zero(&mut self, t: TypeId, span: Span) -> Option<Expr> {
        let kind = match self.types.get(t) {
            Type::Int(_) => ExprKind::Int(0),
            Type::Float(_) => ExprKind::Float(0.0),
            Type::Bool => ExprKind::Bool(false),
            Type::Str => ExprKind::Str("".into()),
            Type::Optional(_) => ExprKind::None,
            Type::List(_) => ExprKind::ListLit(vec![]),
            Type::Dict(..) => ExprKind::DictLit(vec![]),
            Type::Set(_) => ExprKind::SetLit(vec![]),
            _ => return None,
        };
        Some(ex(kind, t, span))
    }

    // ----------------------------------------------------------- functions

    pub fn reserve(&mut self, name: String, params: Vec<(String, TypeId)>, ret: TypeId, span: Span) -> FuncId {
        let id = FuncId(self.funcs.len() as u32);
        let locals: Vec<Local> = params.into_iter().map(|(name, ty)| Local { name, ty, boxed: false, mutated: false, hidden: false }).collect();
        self.funcs.push(Func {
            name,
            symbol: String::new(),
            params: (0..locals.len()).map(|i| LocalId(i as u32)).collect(),
            captures: vec![],
            ret,
            locals,
            body: vec![],
            raises: false,
            self_inout: false,
            is_closure: false,
            origin: None,
            called: None,
            called_as: None,
            export: None,
            defaults: vec![],
            span,
        });
        id
    }

    /// The function made from an instance; its body is translated later.
    pub fn func(&mut self, i: InstId) -> FuncId {
        let i = self.canon.get(i.ix()).copied().unwrap_or(i);
        if let Some(&f) = self.func_ids.get(&i) {
            return f;
        }
        let inst = &self.c.insts[i.ix()];
        let (name, ret, kind) = (inst.name.clone(), inst.ret, inst.kind.clone());
        let span = match &kind {
            InstKind::Fn(f) => self.c.d.func(*f).def.name.span,
            InstKind::Ctor { class, .. } => match self.c.t.get(*class) {
                TyK::Nom(d, _) => self.c.d.ty(d).span,
                _ => inst.at,
            },
            InstKind::Module(_) => inst.at,
        };
        let ret = self.ty(ret);
        let f = self.reserve(name, vec![], ret, span);
        self.func_ids.insert(i, f);
        let mut is_async = false;
        if let InstKind::Fn(d) = kind {
            self.funcs[f.0 as usize].origin = Some(wear_ir::Origin { name: crate::check::origin_of(d), bound: false });
            self.funcs[f.0 as usize].called = Some(self.c.called(d));
            let def = self.c.d.func(d).def;
            if def.is_async || def.body.yields() {
                self.generators.push(f);
            }
            is_async = def.is_async;
        }
        self.funcs[f.0 as usize].self_inout = self.changes.contains(&i);
        if let InstKind::Ctor { class, .. } = kind {
            if self.c.is_class(class) {
                let class = self.c.t.zonk(class);
                let c = self.class(class);
                self.makes(c);
            }
        }
        self.queue.push_back((i, f));
        if is_async {
            self.coroutines.insert(f, LocalId(0));
        }
        f
    }

    /// Translates bodies until nothing new is needed.
    pub fn drain(&mut self) {
        while let Some((i, f)) = self.queue.pop_front() {
            self.inst(i, f);
        }
    }

    fn inst(&mut self, i: InstId, f: FuncId) {
        self.fresh_lambdas();
        let Some(body) = self.c.insts[i.ix()].body.take() else {
            let what = format!("`{}` has no body", self.c.insts[i.ix()].name);
            return self.bug(self.c.insts[i.ix()].at, &what);
        };
        let uses = uses::analyse(self.c, &body.vars, &body.params, &body.stmts, &self.lams, &self.changes);
        if self.funcs[f.0 as usize].self_inout || self.changes.contains(&i) {
            if self.generators.contains(&f) {
                let at = self.funcs[f.0 as usize].span;
                let (en, id) = if self.coroutines.contains_key(&f) { ("an `async` function", "fungsi `async`") } else { ("a generator", "generator") };
                self.diags.push(
                    Diag::error(
                        at,
                        format!("{en} cannot change `self` of a struct: it works on a copy"),
                        format!("{id} tidak bisa mengubah `self` milik struct: ia bekerja pada salinannya"),
                    )
                    .help("use a `class` instead of a `struct`", "pakai `class` (`kelas`), bukan `struct`"),
                );
                return;
            }
            if let Some(v) = body.params.first() {
                let u = &uses.vars[v.ix()];
                if u.boxed || u.inner_assign {
                    let at = self.funcs[f.0 as usize].span;
                    self.diags.push(
                        Diag::error(
                            at,
                            "this method changes `self` of a struct, so a function inside it cannot use `self`",
                            "metode ini mengubah `self` sebuah struct, jadi fungsi di dalamnya tidak bisa memakai `self`",
                        )
                        .help("copy it first: `var me = self`", "salin dulu: `var saya = self`"),
                    );
                    return;
                }
            }
        }
        // `os._exit` waits for nobody, but an error and `sys.exit` do.
        let at_end = self.c.at_end.filter(|_| self.c.uncaught == Some(i));
        let before_exit = at_end.into_iter().chain(self.c.close_files).collect();
        // `self` of a method, or the new object in a constructor.
        let own = match (&self.c.insts[i.ix()].kind, body.stmts.first()) {
            (InstKind::Fn(f), _) if self.c.d.func(*f).has_self() => body.params.first().copied(),
            (InstKind::Ctor { .. }, Some(TStmt { kind: TS::Let(v, _), .. })) => Some(*v),
            _ => None,
        };
        let own = own.filter(|v| !uses.vars[v.ix()].is_assigned());
        self.src = Source { vars: Rc::new(body.vars), uses: Rc::new(uses), lam_funcs: HashMap::default(), before_exit, own };
        let raises = self.raising.of(i);
        self.function(f, None, raises, &body.params, &body.stmts);
    }

    /// Closures of instances that were created during lowering.
    fn fresh_lambdas(&mut self) {
        for i in (0..self.c.lambdas.len()).rev() {
            let id = LamId(i as u32);
            if self.lams.contains_key(&id) {
                break;
            }
            if let LamState::Done(b) = &mut self.c.lambdas[i].state {
                self.lams.insert(id, Rc::new(std::mem::take(b)));
            }
        }
    }

    fn function(&mut self, f: FuncId, lam: Option<LamId>, raises: Kinds, params: &[VarId], body: &TBlock) {
        let uses = self.src.uses.clone();
        let span = self.funcs[f.0 as usize].span;
        self.fns.push(FnState { lam, locals: vec![], map: HashMap::default(), captures: vec![], raises, object: None });
        for v in params {
            let l = self.local(*v, false);
            self.f().map.insert(*v, l);
        }
        let ret = self.funcs[f.0 as usize].ret;
        if self.is_class(ret) && self.coroutines.contains_key(&f) {
            let l = self.new_local("coroutine", ret);
            self.coroutines.insert(f, l);
            self.f().object = Some(ex(ExprKind::Local(l), ret, span));
        }
        let mut out = vec![];
        if let Some(l) = lam {
            for v in uses.captures.get(&l).into_iter().flatten() {
                let id = self.local(*v, uses.vars[v.ix()].boxed);
                self.f().map.insert(*v, id);
                self.f().captures.push(id);
            }
            if uses.alias.contains(&l) {
                let v = (0..uses.vars.len()).find(|v| uses.vars[*v].closure == Some(l));
                if let Some(v) = v.map(|v| VarId(v as u32)) {
                    let id = self.local(v, false);
                    let ty = self.f().locals[id.0 as usize].ty;
                    self.f().map.insert(v, id);
                    out.push(st(StmtKind::Let(id, Some(ex(ExprKind::CurrentClosure, ty, span))), span));
                }
            }
        }
        for v in params {
            self.unshare(*v, &mut out, span);
        }
        out.extend(self.block(body));
        let Some(s) = self.fns.pop() else { return };
        let g = &mut self.funcs[f.0 as usize];
        g.params = (0..params.len()).map(|i| LocalId(i as u32)).collect();
        g.captures = s.captures;
        g.locals = s.locals;
        g.body = out;
    }

    fn f(&mut self) -> &mut FnState {
        self.fns.last_mut().expect("inside a function")
    }

    pub fn new_local(&mut self, name: &str, ty: TypeId) -> LocalId {
        let f = self.f();
        f.locals.push(Local { name: name.to_string(), ty, boxed: false, mutated: false, hidden: true });
        LocalId(f.locals.len() as u32 - 1)
    }

    fn local(&mut self, v: VarId, boxed: bool) -> LocalId {
        let vars = self.src.vars.clone();
        let info = &vars[v.ix()];
        let ty = self.ty(info.ty);
        let id = self.new_local(&info.name, ty);
        let local = &mut self.f().locals[id.0 as usize];
        (local.boxed, local.hidden) = (boxed, info.kind == crate::check::VarKind::Temp);
        id
    }

    /// Declares a variable; every declaration in the program makes a new one.
    fn declare(&mut self, v: VarId) -> LocalId {
        let boxed = self.src.uses.vars[v.ix()].boxed;
        let id = self.local(v, boxed);
        self.f().map.insert(v, id);
        id
    }

    /// Parameters and loop variables that closures share move into a shared variable.
    fn unshare(&mut self, v: VarId, out: &mut Block, span: Span) {
        if !self.src.uses.vars[v.ix()].boxed {
            return;
        }
        let from = self.f().map[&v];
        let ty = self.f().locals[from.0 as usize].ty;
        let to = self.declare(v);
        out.push(st(StmtKind::Let(to, Some(ex(ExprKind::Local(from), ty, span))), span));
    }

    fn var(&mut self, v: VarId, span: Span) -> Expr {
        let own = self.src.uses.vars[v.ix()].closure;
        let lam = self.f().lam;
        if let Some(&l) = self.f().map.get(&v) {
            let ty = self.f().locals[l.0 as usize].ty;
            return ex(ExprKind::Local(l), ty, span);
        }
        let ty = self.src.vars.clone()[v.ix()].ty;
        let ty = self.ty(ty);
        if own.is_some() && own == lam {
            return ex(ExprKind::CurrentClosure, ty, span);
        }
        if let Some(l) = own {
            // Defined after the function that uses it.
            return self.closure(l, ty, span);
        }
        let name = self.src.vars[v.ix()].name.clone();
        self.bug(span, &format!("variable `{name}` has no place"));
        ex(ExprKind::Int(0), ty, span)
    }

    fn global(&mut self, g: GlobId) -> GlobalId {
        if let Some(&id) = self.glob_ids.get(&g) {
            return id;
        }
        let ty = self.c.globals[g.ix()].ty;
        let ty = self.ty(ty);
        let id = GlobalId(self.globals.len() as u32);
        let d = &self.c.d.globals[g.ix()];
        let varies = !d.is_const && !self.c.loaded.mods[d.module.0 as usize].is_std;
        self.globals.push(Global { name: d.name.to_string(), symbol: String::new(), ty, needs_check: false, varies });
        self.glob_ids.insert(g, id);
        id
    }

    fn external(&mut self, x: ExtId) -> ExternId {
        if let Some(&id) = self.ext_ids.get(&x) {
            return id;
        }
        let (def, module) = (self.c.d.externs[x.ix()].def, self.c.d.externs[x.ix()].module);
        let mut params = vec![];
        for p in &def.params {
            let t = p.ty.as_ref().map_or(INT, |te| self.c.lower_type_in(te, module, &[]));
            params.push(self.ty(t));
        }
        let ret = match &def.ret {
            Some(te) => {
                let t = self.c.lower_ret_in(te, module, &[]);
                self.ty(t)
            }
            None => UNIT_T,
        };
        let id = ExternId(self.externs.len() as u32);
        self.externs.push(Extern { name: def.name.name.to_string(), params, ret, c: def.c.clone(), js: def.js.clone() });
        self.ext_ids.insert(x, id);
        id
    }

    // ---------------------------------------------------------- statements

    fn block(&mut self, b: &TBlock) -> Block {
        let mut out = vec![];
        self.stmts(b, &mut out);
        out
    }

    pub fn stmts(&mut self, b: &TBlock, out: &mut Block) {
        let uses = self.src.uses.clone();
        let places = uses.places.get(&(b as *const TBlock)).map_or(&[][..], |v| v);
        let mut next = 0;
        for i in 0..=b.len() {
            let mut merged = None;
            while let Some((at, v)) = places.get(next).copied().filter(|p| p.0 == i) {
                next += 1;
                let span = b.get(at).map_or(Span::default(), |s| s.span);
                if let Some(TStmt { kind: TS::Assign(TExpr { kind: TK::Var(w), .. }, x), .. }) = b.get(at) {
                    if *w == v && !uses::mentions(x, v, &uses.captures) {
                        merged = Some((v, x));
                        continue;
                    }
                }
                let l = self.declare(v);
                out.push(st(StmtKind::Let(l, None), span));
            }
            let Some(s) = b.get(i) else { break };
            match merged {
                Some((v, x)) => self.let_stmt(v, Some(x), s.span, out),
                None => self.stmt(s, out),
            }
        }
    }

    fn let_stmt(&mut self, v: VarId, x: Option<&TExpr>, span: Span, out: &mut Block) {
        let value = match x {
            Some(TExpr { kind: TK::Zero, .. }) => {
                let ty = self.src.vars[v.ix()].ty;
                let ty = self.ty(ty);
                self.zero(ty, span)
            }
            // A closure that shares the variable it is stored in.
            Some(x) if self.src.uses.vars[v.ix()].closure.is_none() && uses::mentions(x, v, &self.src.uses.clone().captures) => {
                let l = self.declare(v);
                out.push(st(StmtKind::Let(l, None), span));
                let e = self.expr(x);
                let ty = e.ty;
                out.push(st(StmtKind::Assign(ex(ExprKind::Local(l), ty, span), e), span));
                return;
            }
            Some(x) => Some(self.expr(x)),
            None => None,
        };
        let l = self.declare(v);
        if value.is_none() {
            // The element of a `for` stays until the next one is there, as in Python.
            self.f().locals[l.0 as usize].hidden = false;
        }
        out.push(st(StmtKind::Let(l, value), span));
    }

    /// Puts the result of a coroutine, or an element, into its object.
    fn hand_over(&mut self, e: &TExpr, span: Span, out: &mut Block) {
        let e = self.expr(e);
        let Some(object) = self.f().object.clone() else { return };
        let place = self.handed_over(object);
        let step = place.ty;
        let Type::Optional(inner) = *self.types.get(step) else { return self.bug(span, "a coroutine without a place for its result") };
        self.peeled(e, span, out, |e| StmtKind::Assign(place, step_of(e, inner, step)));
    }

    /// The field `__value` of a coroutine.
    fn handed_over(&mut self, object: Expr) -> Expr {
        let span = object.span;
        let ty = match self.types.get(object.ty) {
            Type::Class(c) => self.classes[c.0 as usize].fields[1].ty,
            _ => object.ty,
        };
        ex(ExprKind::Field(Box::new(object), 1), ty, span)
    }

    /// Leaves an `async` function for a while, with or without an element.
    fn pause(&mut self, element: bool, span: Span, out: &mut Block) {
        let step = self.types.intern(Type::Optional(BOOL_T));
        let e = ex(ExprKind::Some(Box::new(boolean(element, span))), step, span);
        out.push(st(StmtKind::Return(Some(e)), span));
    }

    /// Emits `make(value)` with the statements inside `value` moved in front of it.
    fn peeled(&mut self, e: Expr, span: Span, out: &mut Block, make: impl FnOnce(Expr) -> StmtKind) {
        match e.kind {
            ExprKind::Block(mut ss, v) => {
                let mut v = *v;
                while let ExprKind::Block(more, w) = v.kind {
                    ss.extend(more);
                    v = *w;
                }
                ss.push(st(make(v), span));
                out.push(st(StmtKind::Block(ss), span));
            }
            _ => out.push(st(make(e), span)),
        }
    }

    fn stmt(&mut self, s: &TStmt, out: &mut Block) {
        let span = s.span;
        match &s.kind {
            TS::Let(v, x) => self.let_stmt(*v, x.as_ref(), span, out),
            TS::Assign(p, x) => {
                if let Some(call) = self.set_viewed(p, x) {
                    return out.push(st(StmtKind::Expr(call), span));
                }
                let mut pre = vec![];
                let mut post = vec![];
                // `xs[9] = d["z"]`: the error of the value comes before that of the place.
                let first = self.may_raise(p) && self.may_raise(x);
                let first = if first {
                    let value = self.expr(x);
                    Some(self.hold(value, "value", &mut pre))
                } else {
                    None
                };
                let place = match &p.kind {
                    // A new key is added.
                    TK::DictIndex(d, k) => {
                        let d = self.element(d, &mut pre);
                        let k = self.expr(k);
                        ex(ExprKind::DictIndex(Box::new(d), Box::new(k)), self.ty(p.ty), p.span)
                    }
                    TK::Index(xs, i, unchecked) => self.list_item(xs, i, *unchecked, "list assignment index out of range", p, &mut pre),
                    _ => self.place(p, &mut pre, &mut post),
                };
                let value = if let Some(value) = first {
                    value
                } else if matches!(x.kind, TK::Zero) {
                    match self.zero(place.ty, span) {
                        Some(z) => z,
                        // `del x` lets go of the object.
                        None if matches!(self.types.get(place.ty), Type::Class(_)) => ex(ExprKind::None, place.ty, span),
                        None => return,
                    }
                } else {
                    self.expr(x)
                };
                let direct = matches!(place.kind, ExprKind::Local(_) | ExprKind::Global(_));
                if pre.is_empty() && direct {
                    return self.peeled(value, span, out, |v| StmtKind::Assign(place, v));
                }
                pre.push(st(StmtKind::Assign(place, value), span));
                self.wrap(pre, post, span, out);
            }
            TS::OpAssign(p, op, x) => {
                let (mut pre, mut post) = (vec![], vec![]);
                let place = self.place(p, &mut pre, &mut post);
                let value = self.expr(x);
                let value = self.right_operand(*op, value, false, span);
                pre.push(st(StmtKind::OpAssign(place, *op, value), span));
                self.wrap(pre, post, span, out);
            }
            TS::StrAppend(p, x) => {
                let (mut pre, mut post) = (vec![], vec![]);
                let place = self.place(p, &mut pre, &mut post);
                let value = self.expr(x);
                if matches!(&value.kind, ExprKind::Str(s) if s.is_empty()) {
                    return;
                }
                pre.push(st(StmtKind::StrAppend(place, value), span));
                self.wrap(pre, post, span, out);
            }
            TS::Expr(e) => self.effect(e, out),
            TS::If(c, a, b) => {
                let c = self.expr(c);
                if let ExprKind::Bool(k) = c.kind {
                    let ss = self.block(if k { a } else { b });
                    self.scoped(ss, span, out);
                    return;
                }
                let (a, b) = (self.block(a), self.block(b));
                self.peeled(c, span, out, |c| match (a.is_empty(), &c.kind) {
                    (true, _) if b.is_empty() => StmtKind::Expr(c),
                    (true, _) => StmtKind::If(not(c), b, vec![]),
                    _ => StmtKind::If(c, a, b),
                });
                if matches!(out.last(), Some(Stmt { kind: StmtKind::Expr(e), .. }) if is_simple(e)) {
                    out.pop();
                }
            }
            TS::Loop { cond, body, step } => {
                let cond = self.expr(cond);
                if matches!(cond.kind, ExprKind::Bool(false)) {
                    return;
                }
                let body = self.block(body);
                let step = self.block(step);
                out.push(st(StmtKind::Loop { cond, body, step }, span));
            }
            TS::ForRange { var, start, end, step, body } => {
                let (start, end) = (self.expr(start), self.expr(end));
                let l = self.local(*var, false);
                self.f().map.insert(*var, l);
                let mut ss = vec![];
                self.unshare(*var, &mut ss, span);
                self.stmts(body, &mut ss);
                out.push(st(StmtKind::ForRange { var: l, start, end, step: *step, body: ss }, span));
            }
            TS::Break => out.push(st(StmtKind::Break, span)),
            TS::Continue => out.push(st(StmtKind::Continue, span)),
            TS::Return(None) => out.push(st(StmtKind::Return(None), span)),
            TS::Return(Some(e)) if self.f().object.is_some() => {
                self.hand_over(e, span, out);
                out.push(st(StmtKind::Return(None), span));
            }
            TS::Return(Some(e)) => {
                let e = self.expr(e);
                self.peeled(e, span, out, |e| StmtKind::Return(Some(e)));
            }
            TS::Yield(e) if self.f().object.is_some() => {
                self.hand_over(e, span, out);
                self.pause(true, span, out);
            }
            TS::Pause => self.pause(false, span, out),
            // Until `generators` takes the function apart, a value that is returned is one that is
            // sent out, and a plain `return` ends the generator.
            TS::Yield(e) => {
                let step = self.c.t.mk(TyK::Step(e.ty));
                let step = self.ty(step);
                let e = self.expr(e);
                let Type::Optional(inner) = *self.types.get(step) else { return self.bug(span, "a step without an element") };
                self.peeled(e, span, out, |e| StmtKind::Return(Some(step_of(e, inner, step))));
            }
            TS::Raise(e) => {
                let e = self.expr(e);
                self.peeled(e, span, out, StmtKind::Raise);
            }
            TS::Try { body, catches, finally } => {
                let around = self.f().raises;
                self.f().raises |= raising::caught(self.c, catches, finally.is_some());
                let body = self.block(body);
                self.f().raises = around;
                if finally.is_some() {
                    self.f().raises |= raising::caught(self.c, &[], true);
                }
                let mut cs = vec![];
                for (i, c) in catches.iter().enumerate() {
                    if self.is_viewed(c.class) {
                        cs.push(self.handlers(&catches[i..], span));
                        break;
                    }
                    let class = self.ty(c.class);
                    let Type::Class(class) = *self.types.get(class) else { continue };
                    let mut ss = vec![];
                    let var = c.var.map(|v| {
                        let l = self.local(v, false);
                        self.f().map.insert(v, l);
                        self.unshare(v, &mut ss, span);
                        l
                    });
                    self.stmts(&c.body, &mut ss);
                    cs.push(Catch { class, var, body: ss });
                }
                self.f().raises = around;
                let finally = finally.as_ref().map(|b| self.block(b)).filter(|b| !b.is_empty());
                if cs.is_empty() && finally.is_none() {
                    self.scoped(body, span, out);
                } else if !body.is_empty() {
                    out.push(st(StmtKind::Try { body, catches: cs, finally }, span));
                } else if let Some(f) = finally {
                    self.scoped(f, span, out);
                }
            }
            TS::Block(b) => {
                let ss = self.block(b);
                self.scoped(ss, span, out);
            }
        }
    }

    /// Adds a nested block; the braces are left out when it declares nothing.
    fn scoped(&mut self, ss: Block, span: Span, out: &mut Block) {
        if ss.iter().any(|s| matches!(s.kind, StmtKind::Let(..))) {
            out.push(st(StmtKind::Block(ss), span));
        } else {
            out.extend(ss);
        }
    }

    fn wrap(&mut self, mut pre: Block, post: Block, span: Span, out: &mut Block) {
        pre.extend(post);
        self.scoped(pre, span, out);
    }

    /// Storage to change. A struct inside an optional is changed in a copy that is written back.
    fn place(&mut self, e: &TExpr, pre: &mut Block, post: &mut Block) -> Expr {
        let ty = self.ty(e.ty);
        let span = e.span;
        match &e.kind {
            TK::Field(o, i) if uses::is_struct(self.c, o.ty) => {
                let o = self.place(o, pre, post);
                ex(ExprKind::Field(Box::new(o), *i), ty, span)
            }
            TK::Field(o, i) if self.is_viewed(o.ty) => {
                let object = self.expr(o);
                let object = match self.field(o, *i, object, ty, span) {
                    Ok(e) => return e,
                    Err(e) => self.hold(e, "of", pre),
                };
                let v = self.new_local("part", ty);
                let part = ex(ExprKind::Local(v), ty, span);
                let value = self.ask(o.ty, Access::Get(*i), object.clone(), None, span);
                pre.push(st(StmtKind::Let(v, Some(value)), span));
                let back = self.ask(o.ty, Access::Set(*i), object, Some(part.clone()), span);
                post.insert(0, st(StmtKind::Expr(back), span));
                part
            }
            TK::Unwrap(o, checked) if !matches!(self.types.get(ty), Type::Class(_) | Type::List(_) | Type::Dict(..) | Type::Set(_)) => {
                let o = self.place(o, pre, post);
                let v = self.new_local("part", ty);
                let part = ex(ExprKind::Local(v), ty, span);
                let value = ex(ExprKind::Unwrap { expr: Box::new(o.clone()), checked: *checked }, ty, span);
                pre.push(st(StmtKind::Let(v, Some(value)), span));
                let opt = o.ty;
                post.insert(0, st(StmtKind::Assign(o, ex(ExprKind::Some(Box::new(part.clone())), opt, span)), span));
                part
            }
            TK::Global(g) => {
                let g = self.global(*g);
                ex(ExprKind::Global(g), ty, span)
            }
            TK::Index(..) | TK::DictIndex(..) => self.element(e, pre),
            TK::Block(test, _) if behind_test(e).is_some() => {
                self.stmts(test, pre);
                self.place(behind_test(e).expect("a variable"), pre, post)
            }
            _ => self.expr(e),
        }
    }

    /// `xs[i]` or `d[k]`. Tests whether it exists go to `out`.
    fn element(&mut self, e: &TExpr, out: &mut Block) -> Expr {
        let (ty, span) = (self.ty(e.ty), e.span);
        let kind = match &e.kind {
            TK::Index(xs, i, unchecked) => return self.list_item(xs, i, *unchecked, "list index out of range", e, out),
            TK::DictIndex(d, k) => {
                let d = self.element(d, out);
                let kt = self.c.t.zonk(k.ty);
                let k = self.expr(k);
                let (d, k) = self.has_key(d, k, kt, span, out);
                ExprKind::DictIndex(Box::new(d), Box::new(k))
            }
            _ => return self.expr(e),
        };
        ex(kind, ty, span)
    }

    /// `xs[i]`, which is `e`, with the text of the error for a wrong index.
    fn list_item(&mut self, xs: &TExpr, i: &TExpr, unchecked: bool, message: &str, e: &TExpr, out: &mut Block) -> Expr {
        let (ty, span) = (self.ty(e.ty), e.span);
        let xs = self.element(xs, out);
        let (mut xs, mut i) = (xs, self.expr(i));
        if !unchecked {
            (xs, i) = self.in_range(xs, i, Builtin::ListLen, message, span, out);
        }
        ex(ExprKind::Index { list: Box::new(xs), index: Box::new(i), unchecked }, ty, span)
    }

    /// Evaluating `e` can end with an error that a `try` waits for.
    fn may_raise(&mut self, e: &TExpr) -> bool {
        if self.f().raises == 0 || e.is_simple() {
            return false;
        }
        match &e.kind {
            TK::Index(..) | TK::DictIndex(..) | TK::Stop(..) | TK::Block(..) | TK::Await(_) => return true,
            TK::Call(..) | TK::CallMethod(..) | TK::CallClosure(..) | TK::CallExtern(..) | TK::Builtin(..) => return true,
            TK::Binary(BinOp::Div | BinOp::FloorDiv | BinOp::Mod | BinOp::Shl | BinOp::Shr, ..) => return true,
            _ => {}
        }
        let mut found = false;
        each_part(e, &mut |x| found = found || self.may_raise(x));
        found
    }

    /// Runs an expression whose value nobody wants.
    fn effect(&mut self, e: &TExpr, out: &mut Block) {
        let span = e.span;
        match &e.kind {
            TK::Print(parts, stderr) => {
                let mut ps = vec![];
                for p in parts {
                    match &p.kind {
                        TK::ToStr(x) if matches!(self.c.t.kind_ref(x.ty), TyK::Int(_) | TyK::Float(_) | TyK::Bool | TyK::Str) => {
                            ps.push(self.expr(x))
                        }
                        _ => ps.push(self.expr(p)),
                    }
                }
                if !ps.is_empty() {
                    out.push(st(StmtKind::Print { parts: ps, stderr: *stderr }, span));
                }
            }
            TK::Block(ss, v) => {
                let mut b = self.block(ss);
                self.effect(v, &mut b);
                self.scoped(b, span, out);
            }
            TK::Cond(c, a, b) => {
                let c = self.expr(c);
                let (mut x, mut y) = (vec![], vec![]);
                self.effect(a, &mut x);
                self.effect(b, &mut y);
                out.push(st(StmtKind::If(c, x, y), span));
            }
            TK::And(a, b) | TK::Or(a, b) => {
                let c = self.expr(a);
                let mut x = vec![];
                self.effect(b, &mut x);
                let c = if matches!(e.kind, TK::Or(..)) { not(c) } else { c };
                out.push(st(StmtKind::If(c, x, vec![]), span));
            }
            TK::Some(a)
            | TK::Upcast(a)
            | TK::Downcast(a)
            | TK::DowncastChecked(a)
            | TK::Cast(a)
            | TK::IsNone(a)
            | TK::EnumTag(a)
            | TK::Field(a, _) => {
                self.effect(a, out)
            }
            TK::Zero | TK::Error | TK::Lambda(_) | TK::Global(_) => {}
            // `del xs[i]`
            TK::Builtin(Builtin::ListRemoveAt, args) if args.len() == 2 && self.f().raises & Stop::Index.bit() != 0 => {
                let (xs, i) = (self.expr(&args[0]), self.expr(&args[1]));
                let mut ss = vec![];
                let (xs, i) = self.in_range(xs, i, Builtin::ListLen, "list assignment index out of range", span, &mut ss);
                let ty = self.ty(e.ty);
                ss.push(st(StmtKind::Expr(bi(Builtin::ListRemoveAt, vec![xs, i], ty, span)), span));
                self.scoped(ss, span, out);
            }
            _ => {
                let x = self.expr(e);
                if is_simple(&x) {
                    return;
                }
                let x = match x.kind {
                    // The statements of a call that changes a struct inside an optional.
                    ExprKind::Block(ss, v) if is_simple(&v) => return self.scoped(ss, span, out),
                    kind => Expr { kind, ..x },
                };
                let last = match &x.kind {
                    ExprKind::Block(_, v) => &v.kind,
                    k => k,
                };
                let ends = matches!(last, ExprKind::Builtin(Builtin::Panic | Builtin::Exit, _));
                let never = *self.c.t.kind_ref(e.ty) == TyK::Never && !ends;
                self.peeled(x, span, out, StmtKind::Expr);
                if never {
                    // The callee never returns; the IR needs to see that.
                    let p = bi(Builtin::Panic, vec![text("unreachable", span)], UNIT_T, span);
                    out.push(st(StmtKind::Expr(p), span));
                }
            }
        }
    }

    // --------------------------------------------------------- expressions

    fn exprs(&mut self, xs: &[TExpr]) -> Vec<Expr> {
        xs.iter().map(|x| self.expr(x)).collect()
    }

    /// Stores a value in a new variable unless it is simple.
    fn hold(&mut self, e: Expr, name: &str, out: &mut Block) -> Expr {
        if is_simple(&e) {
            return e;
        }
        let (ty, span) = (e.ty, e.span);
        let l = self.new_local(name, ty);
        out.push(st(StmtKind::Let(l, Some(e)), span));
        ex(ExprKind::Local(l), ty, span)
    }

    fn with(&mut self, ss: Block, v: Expr) -> Expr {
        if ss.is_empty() {
            return v;
        }
        let (ty, span) = (v.ty, v.span);
        ex(ExprKind::Block(ss, Box::new(v)), ty, span)
    }

    pub fn upcast(&mut self, e: Expr, to: TypeId) -> Expr {
        self.convert(e, to)
    }

    /// `o.x = value` where the object has to be asked which of its fields that is.
    fn set_viewed(&mut self, place: &TExpr, x: &TExpr) -> Option<Expr> {
        let TK::Field(o, i) = &place.kind else { return None };
        if !self.is_viewed(o.ty) {
            return None;
        }
        let (ty, span) = (self.ty(place.ty), place.span);
        let object = self.expr(o);
        let object = self.field(o, *i, object, ty, span).err()?;
        let value = if matches!(x.kind, TK::Zero) { self.zero(ty, span)? } else { self.expr(x) };
        Some(self.ask(o.ty, Access::Set(*i), object, Some(value), span))
    }

    /// Declares `v` with this value.
    pub fn let_value(&mut self, v: VarId, value: Expr, span: Span, out: &mut Block) {
        let l = self.declare(v);
        out.push(st(StmtKind::Let(l, Some(value)), span));
    }

    fn expr(&mut self, e: &TExpr) -> Expr {
        let span = e.span;
        let ty = self.ty(e.ty);
        let kind = match &e.kind {
            TK::Error => {
                self.bug(span, "an expression with an error was compiled");
                ExprKind::Int(0)
            }
            TK::Int(v) => match self.types.get(ty) {
                Type::Float(_) => ExprKind::Float(*v as f64),
                _ => ExprKind::Int(*v),
            },
            TK::Float(v) => ExprKind::Float(*v),
            TK::Bool(v) => ExprKind::Bool(*v),
            TK::Str(s) => ExprKind::Str(s.clone()),
            TK::None => ExprKind::None,
            TK::Zero => match self.zero(ty, span) {
                Some(z) => return z,
                None => {
                    self.bug(span, "a type without a zero value");
                    ExprKind::Int(0)
                }
            },
            TK::Some(a) => {
                let a = self.expr(a);
                if a.ty == ty {
                    return a;
                }
                ExprKind::Some(Box::new(a))
            }
            TK::Var(v) => return self.var(*v, span),
            TK::Global(g) => ExprKind::Global(self.global(*g)),
            TK::Func(i) => ExprKind::FuncRef(self.func(*i)),
            TK::Lambda(l) => return self.closure(*l, ty, span),
            TK::Unary(op, a) => {
                let a = self.expr(a);
                match (op, &a.kind) {
                    (UnOp::Not, _) => return not(a),
                    (UnOp::Neg, ExprKind::Int(v)) => ExprKind::Int(-v),
                    (UnOp::Neg, ExprKind::Float(v)) => ExprKind::Float(-v),
                    _ => ExprKind::Unary(*op, Box::new(a)),
                }
            }
            TK::Binary(op, a, b) => {
                let whole = |e: &TExpr| matches!(&e.kind, TK::Cast(x) if !matches!(self.c.t.kind_ref(x.ty), TyK::Float(_)));
                let ints = whole(a) && whole(b);
                let (a, b) = (self.expr(a), self.expr(b));
                let b = self.right_operand(*op, b, ints, span);
                ExprKind::Binary(*op, Box::new(a), Box::new(b))
            }
            TK::And(a, b) | TK::Or(a, b) => {
                let is_and = matches!(e.kind, TK::And(..));
                let a = self.expr(a);
                if let ExprKind::Bool(k) = a.kind {
                    return if k == is_and { self.expr(b) } else { a };
                }
                let b = self.expr(b);
                if matches!(b.kind, ExprKind::Bool(k) if k == is_and) {
                    return a;
                }
                if is_and { ExprKind::And(Box::new(a), Box::new(b)) } else { ExprKind::Or(Box::new(a), Box::new(b)) }
            }
            TK::Cond(c, a, b) => {
                let c = self.expr(c);
                if let ExprKind::Bool(k) = c.kind {
                    return self.expr(if k { a } else { b });
                }
                let (a, b) = (self.expr(a), self.expr(b));
                ExprKind::Cond(Box::new(c), Box::new(a), Box::new(b))
            }
            TK::Block(ss, v) => {
                let mut out = self.block(ss);
                let v = self.expr(v);
                if let ExprKind::Block(more, v) = v.kind {
                    out.extend(more);
                    return self.with(out, *v);
                }
                return self.with(out, v);
            }
            TK::Cast(a) => {
                let a = self.expr(a);
                if a.ty == ty {
                    return a;
                }
                if matches!((self.types.get(a.ty), self.types.get(ty)), (Type::Float(_), Type::Int(_))) {
                    let mut ss = vec![];
                    let a = self.is_finite(a, &mut ss);
                    return self.with(ss, ex(ExprKind::Cast(Box::new(a)), ty, span));
                }
                match (&a.kind, self.types.get(ty)) {
                    (ExprKind::Int(v), Type::Float(_)) => ExprKind::Float(*v as f64),
                    (ExprKind::Int(v), Type::Int(k)) if *v >= (*k).min() && *v <= (*k).max() => ExprKind::Int(*v),
                    _ => ExprKind::Cast(Box::new(a)),
                }
            }
            TK::Upcast(a) => {
                let a = self.expr(a);
                return self.upcast(a, ty);
            }
            TK::Downcast(a) => {
                self.use_kind(e.ty);
                let a = self.expr(a);
                return self.convert(a, ty);
            }
            TK::DowncastChecked(a) => {
                let shown = self.c.show(e.ty);
                let a = self.expr(a);
                if a.ty == ty && !self.is_viewed(e.ty) || !self.is_class(ty) {
                    return a;
                }
                let mut ss = vec![];
                let a = self.hold(a, "v", &mut ss);
                let test = not(self.class_test(a.clone(), e.ty, span));
                let bad = bi(Builtin::Panic, vec![text(&format!("value is not `{shown}` any more"), span)], UNIT_T, span);
                ss.push(st(StmtKind::If(test, vec![st(StmtKind::Expr(bad), span)], vec![]), span));
                let v = self.convert(a, ty);
                return self.with(ss, v);
            }
            TK::IsInstance(a, t) => {
                let a = self.expr(a);
                if !self.c.is_class(*t) {
                    self.bug(span, "a class test with something else");
                    return boolean(false, span);
                }
                return self.class_test(a, *t, span);
            }
            TK::IsNone(a) => {
                let a = self.expr(a);
                match &a.kind {
                    ExprKind::None => ExprKind::Bool(true),
                    ExprKind::Some(x) if is_simple(x) => ExprKind::Bool(false),
                    _ => ExprKind::IsNone(Box::new(a)),
                }
            }
            TK::Unwrap(a, checked) => {
                let a = self.expr(a);
                if a.ty == ty {
                    return a;
                }
                match a.kind {
                    ExprKind::Some(x) => return *x,
                    _ => ExprKind::Unwrap { expr: Box::new(a), checked: *checked },
                }
            }
            TK::Call(i, args) => return self.call(*i, args, ty, span),
            TK::CallMethod(i, args) => {
                let args = self.exprs(args);
                return self.method(*i, args, ty, span);
            }
            TK::CallClosure(f, args) => {
                let f = self.expr(f);
                let args = self.exprs(args);
                if let ExprKind::FuncRef(g) = f.kind {
                    ExprKind::Call(g, args)
                } else {
                    ExprKind::CallClosure(Box::new(f), args)
                }
            }
            TK::CallExtern(x, args) => {
                let args = self.exprs(args);
                ExprKind::CallExtern(self.external(*x), args)
            }
            TK::Builtin(b, args) => {
                let mut args = self.exprs(args);
                if !matches!(b, Builtin::Exit) || self.src.before_exit.is_empty() {
                    return self.builtin(*b, args, ty, span);
                }
                // `exit` does not release the variables, so open files are closed first.
                let mut ss = vec![];
                args = args.into_iter().map(|a| self.hold(a, "code", &mut ss)).collect();
                for f in self.src.before_exit.clone() {
                    let call = ex(ExprKind::Call(self.func(f), vec![]), UNIT_T, span);
                    ss.push(st(StmtKind::Expr(call), span));
                }
                return self.with(ss, bi(Builtin::Exit, args, ty, span));
            }
            TK::New => {
                if !self.is_class(ty) {
                    self.bug(span, "a new object of a type that is no class");
                    return ex(ExprKind::None, ty, span);
                }
                // The code that copies objects names all subclasses. There is no object of one that nobody creates, and its
                // methods may not have been checked.
                let class = self.c.t.zonk(e.ty);
                if !self.constructed.contains(&class) {
                    let stop = bi(Builtin::Panic, vec![text("unreachable", span)], UNIT_T, span);
                    let none = ex(ExprKind::None, self.types.intern(Type::Optional(ty)), span);
                    let value = ExprKind::Unwrap { expr: Box::new(none), checked: false };
                    return self.with(vec![st(StmtKind::Expr(stop), span)], ex(value, ty, span));
                }
                let c = self.class(class);
                self.makes(c);
                let class = self.types.intern(Type::Class(c));
                return self.upcast(ex(ExprKind::New(c), class, span), ty);
            }
            TK::StructLit(xs) => {
                let xs = self.exprs(xs);
                let Type::Struct(s) = *self.types.get(ty) else {
                    self.bug(span, "a struct value of another type");
                    return ex(ExprKind::None, ty, span);
                };
                ExprKind::StructLit(s, xs)
            }
            TK::EnumLit(v, xs) => {
                let xs = self.exprs(xs);
                let Type::Enum(s) = *self.types.get(ty) else {
                    self.bug(span, "an enum value of another type");
                    return ex(ExprKind::None, ty, span);
                };
                ExprKind::EnumLit(s, *v, xs)
            }
            TK::TupleLit(xs) => ExprKind::TupleLit(self.exprs(xs)),
            TK::ListLit(xs) => ExprKind::ListLit(self.exprs(xs)),
            TK::SetLit(xs) => ExprKind::SetLit(self.exprs(xs)),
            TK::DictLit(kvs) => ExprKind::DictLit(kvs.iter().map(|(k, v)| (self.expr(k), self.expr(v))).collect()),
            TK::Field(o, i) if !self.views.is_empty() => {
                let object = self.expr(o);
                return match self.field(o, *i, object, ty, span) {
                    Ok(e) => e,
                    Err(object) => self.ask(o.ty, Access::Get(*i), object, None, span),
                };
            }
            TK::Field(o, i) => ExprKind::Field(Box::new(self.expr(o)), *i),
            TK::TupleField(o, i) => {
                let o = self.expr(o);
                match o.kind {
                    ExprKind::TupleLit(mut xs) if xs.iter().all(is_simple) => return xs.swap_remove(*i as usize),
                    _ => ExprKind::TupleField(Box::new(o), *i),
                }
            }
            TK::EnumTag(o) => ExprKind::EnumTag(Box::new(self.expr(o))),
            TK::EnumField(o, v, i) => ExprKind::EnumField(Box::new(self.expr(o)), *v, *i),
            TK::Index(..) | TK::DictIndex(..) => {
                let mut ss = vec![];
                let x = self.element(e, &mut ss);
                return self.with(ss, x);
            }
            TK::Raises(kind) => ExprKind::Bool(self.f().raises & kind.bit() != 0),
            TK::Stop(kind, text) => {
                let raises = self.f().raises & kind.bit() != 0;
                if let (true, Stop::Key, TK::Repr(key)) = (raises, kind, &text.kind) {
                    let k = self.expr(key);
                    return self.raise_key(k, key.ty, span);
                }
                let x = self.expr(text);
                if raises {
                    return self.raise(*kind, x, span);
                }
                let before = match (kind, &x.kind) {
                    (Stop::Key, _) => "key not found: ",
                    (Stop::Assert, ExprKind::Str(s)) if s.is_empty() => "assertion failed",
                    (Stop::Assert, _) => "assertion failed: ",
                    _ => "",
                };
                let all = concat(vec![self::text(before, span), x], span);
                ExprKind::Builtin(Builtin::Panic, vec![all])
            }
            TK::ToStr(a) => {
                let x = self.expr(a);
                return self.text_of(Op::Str, x, a.ty);
            }
            TK::Repr(a) => {
                let x = self.expr(a);
                return self.text_of(Op::Repr, x, a.ty);
            }
            TK::Hash(a) => {
                let x = self.expr(a);
                return self.hash_of(x, a.ty);
            }
            TK::Cmp(op, a, b) => {
                let (x, y) = (self.expr(a), self.expr(b));
                return self.compare(*op, x, y, a.ty, span);
            }
            TK::Concat(ps) => {
                let ps = self.exprs(ps);
                return concat(ps, span);
            }
            TK::Print(..) => {
                self.bug(span, "a print call used as a value");
                ExprKind::Int(0)
            }
            TK::WeakRead(a) => {
                let mut ss = vec![];
                let a = self.expr(a);
                let a = self.hold(a, "w", &mut ss);
                let Type::Optional(inner) = *self.types.get(a.ty) else { return a };
                let weak = ex(ExprKind::Unwrap { expr: Box::new(a.clone()), checked: false }, inner, span);
                let get = bi(Builtin::WeakGet, vec![weak], ty, span);
                let none = ex(ExprKind::None, ty, span);
                let c = ex(ExprKind::IsNone(Box::new(a)), BOOL_T, span);
                let r = ex(ExprKind::Cond(Box::new(c), Box::new(none), Box::new(get)), ty, span);
                return self.with(ss, r);
            }
            TK::WeakMake(a) => {
                let Type::Optional(weak) = *self.types.get(ty) else { return self.expr(a) };
                let a = self.expr(a);
                let make = |x: Expr| ex(ExprKind::Some(Box::new(bi(Builtin::WeakNew, vec![x], weak, span))), ty, span);
                match a.kind {
                    ExprKind::None => ExprKind::None,
                    ExprKind::Some(x) => return make(*x),
                    _ => {
                        let mut ss = vec![];
                        let Type::Optional(class) = *self.types.get(a.ty) else { return make(a) };
                        let a = self.hold(a, "w", &mut ss);
                        let some = make(ex(ExprKind::Unwrap { expr: Box::new(a.clone()), checked: false }, class, span));
                        let none = ex(ExprKind::None, ty, span);
                        let c = ex(ExprKind::IsNone(Box::new(a)), BOOL_T, span);
                        let r = ex(ExprKind::Cond(Box::new(c), Box::new(none), Box::new(some)), ty, span);
                        return self.with(ss, r);
                    }
                }
            }
            TK::Own => {
                if let Some(object) = self.f().object.clone() {
                    // Its class gets the `__del__` of `async_iter`.
                    if let Type::Class(c) = *self.types.get(object.ty) {
                        if !self.made.contains(&c) {
                            self.made.push(c);
                        }
                    }
                    // `generators` gives the variable the class of this function.
                    return ex(ExprKind::Upcast(Box::new(object)), ty, span);
                }
                self.bug(span, "an object of a function that is no coroutine");
                ExprKind::None
            }
            TK::GenStep(a) => {
                let a = self.expr(a);
                return self.next_step(a, ty);
            }
            TK::Step(a) => {
                let a = self.expr(a);
                let Type::Optional(inner) = *self.types.get(ty) else { return a };
                return step_of(a, inner, ty);
            }
            TK::StepValue(a) => {
                let a = self.expr(a);
                return self.step_value(a, ty);
            }
            TK::Await(a) => {
                let a = self.expr(a);
                let l = self.new_local("awaited", a.ty);
                let c = ex(ExprKind::Local(l), a.ty, span);
                let step = self.types.intern(Type::Optional(BOOL_T));
                let step = self.next_step(c.clone(), step);
                let goes_on = not(ex(ExprKind::IsNone(Box::new(step)), BOOL_T, span));
                let mut body = vec![];
                self.pause(false, span, &mut body);
                let mut run = vec![
                    st(StmtKind::Let(l, Some(a)), span),
                    st(StmtKind::Loop { cond: goes_on, body, step: vec![] }, span),
                ];
                // The coroutine and what it was called with go away at once, before the result is used.
                if ty == UNIT_T {
                    let nothing = ex(ExprKind::Block(vec![], Box::new(ex(ExprKind::Int(0), INT_T, span))), ty, span);
                    return self.with(vec![st(StmtKind::Block(run), span)], nothing);
                }
                let value = self.handed_over(c);
                let value = self.step_value(value, ty);
                let r = self.new_local("result", ty);
                let result = ex(ExprKind::Local(r), ty, span);
                run.push(st(StmtKind::Assign(result.clone(), value), span));
                return self.with(vec![st(StmtKind::Let(r, None), span), st(StmtKind::Block(run), span)], result);
            }
            TK::TypeName(a) => {
                let shown = self.c.show(a.ty);
                let x = self.expr(a);
                if self.is_class(x.ty) {
                    return bi(Builtin::ClassName, vec![x], STR_T, span);
                }
                let name = text(&shown, span);
                if !runs_code(a) {
                    return name;
                }
                return self.with(vec![st(StmtKind::Expr(x), span)], name);
            }
        };
        ex(kind, ty, span)
    }

    // -------------------------------------------------- errors to be caught

    fn raise(&mut self, kind: Stop, text: Expr, span: Span) -> Expr {
        let f = self.func(self.c.raisers[kind as usize]);
        let mut args = vec![text];
        if let Stop::Key = kind {
            args.push(ex(ExprKind::Bool(false), BOOL_T, span));
        }
        ex(ExprKind::Call(f, args), UNIT_T, span)
    }

    /// `KeyError` has the key itself if it is a text, else its `repr`.
    fn raise_key(&mut self, key: Expr, ty: Ty, span: Span) -> Expr {
        let shown = key.ty != STR_T;
        let text = if shown { self.text_of(Op::Repr, key, ty) } else { key };
        let f = self.func(self.c.raisers[Stop::Key as usize]);
        ex(ExprKind::Call(f, vec![text, ex(ExprKind::Bool(shown), BOOL_T, span)]), UNIT_T, span)
    }

    /// Both operands evaluated in this order, so that they can be used twice.
    fn hold_both(&mut self, a: Expr, b: Expr, out: &mut Block) -> (Expr, Expr) {
        let a = if is_simple(&b) {
            if is_path(&a) { a } else { self.hold(a, "xs", out) }
        } else {
            let (ty, span) = (a.ty, a.span);
            let l = self.new_local("xs", ty);
            out.push(st(StmtKind::Let(l, Some(a)), span));
            ex(ExprKind::Local(l), ty, span)
        };
        (a, self.hold(b, "i", out))
    }

    fn in_range(&mut self, xs: Expr, i: Expr, len: Builtin, message: &str, span: Span, out: &mut Block) -> (Expr, Expr) {
        if self.f().raises & Stop::Index.bit() == 0 {
            return (xs, i);
        }
        let (xs, i) = self.hold_both(xs, i, out);
        let mut says = text(message, span);
        let len = bi(len, vec![xs.clone()], INT_T, span);
        let less = |a: Expr, b: Expr| ex(ExprKind::Binary(BinOp::Lt, Box::new(a), Box::new(b)), BOOL_T, span);
        let inside = less(i.clone(), len.clone());
        let ok = match i.kind {
            ExprKind::Int(n) if n >= 0 => inside,
            _ => {
                let least = ex(ExprKind::Unary(UnOp::Neg, Box::new(len.clone())), INT_T, span);
                let ge = ex(ExprKind::Binary(BinOp::Ge, Box::new(i.clone()), Box::new(least)), BOOL_T, span);
                ex(ExprKind::And(Box::new(inside), Box::new(ge)), BOOL_T, span)
            }
        };
        if message == POP_RANGE {
            // `[].pop(0)`
            let empty = ex(ExprKind::Binary(BinOp::Eq, Box::new(len), Box::new(ex(ExprKind::Int(0), INT_T, span))), BOOL_T, span);
            let t = says.ty;
            says = ex(ExprKind::Cond(Box::new(empty), Box::new(text("pop from empty list", span)), Box::new(says)), t, span);
        }
        let raise = self.raise(Stop::Index, says, span);
        out.push(st(StmtKind::If(not(ok), vec![st(StmtKind::Expr(raise), span)], vec![]), span));
        (xs, i)
    }

    fn not_empty(&mut self, xs: Expr, span: Span) -> Expr {
        if self.f().raises & Stop::Index.bit() == 0 {
            return xs;
        }
        let mut ss = vec![];
        let xs = self.hold(xs, "xs", &mut ss);
        let len = bi(Builtin::ListLen, vec![xs.clone()], INT_T, span);
        let zero = ex(ExprKind::Int(0), INT_T, span);
        let empty = ex(ExprKind::Binary(BinOp::Eq, Box::new(len), Box::new(zero)), BOOL_T, span);
        let raise = self.raise(Stop::Index, text("pop from empty list", span), span);
        ss.push(st(StmtKind::If(empty, vec![st(StmtKind::Expr(raise), span)], vec![]), span));
        self.with(ss, xs)
    }

    fn has_key(&mut self, d: Expr, k: Expr, kt: Ty, span: Span, out: &mut Block) -> (Expr, Expr) {
        if self.f().raises & Stop::Key.bit() == 0 {
            return (d, k);
        }
        let (d, k) = self.hold_both(d, k, out);
        let has = bi(Builtin::DictHas, vec![d.clone(), k.clone()], BOOL_T, span);
        let raise = self.raise_key(k.clone(), kt, span);
        out.push(st(StmtKind::If(not(has), vec![st(StmtKind::Expr(raise), span)], vec![]), span));
        (d, k)
    }

    /// A test that raises the error; `out` gets it. The caller knows that the error is caught.
    fn raise_if(&mut self, test: Expr, kind: Stop, message: Expr, out: &mut Block) {
        let span = test.span;
        let raise = self.raise(kind, message, span);
        out.push(st(StmtKind::If(test, vec![st(StmtKind::Expr(raise), span)], vec![]), span));
    }

    /// The right operand of a division or a shift. `ints`: the operands were whole numbers.
    fn right_operand(&mut self, op: BinOp, b: Expr, ints: bool, span: Span) -> Expr {
        let float = matches!(self.types.get(b.ty), Type::Float(_));
        let (kind, compare, message) = match op {
            BinOp::Div if ints => (Stop::Zero, BinOp::Eq, "division by zero"),
            BinOp::Div => (Stop::Zero, BinOp::Eq, "float division by zero"),
            BinOp::FloorDiv if float => (Stop::Zero, BinOp::Eq, "float floor division by zero"),
            BinOp::FloorDiv => (Stop::Zero, BinOp::Eq, "integer division or modulo by zero"),
            BinOp::Mod if float => (Stop::Zero, BinOp::Eq, "float modulo by zero"),
            BinOp::Mod => (Stop::Zero, BinOp::Eq, "integer modulo by zero"),
            BinOp::Shl | BinOp::Shr => (Stop::Value, BinOp::Lt, "negative shift count"),
            _ => return b,
        };
        let known = match b.kind {
            ExprKind::Int(n) => n > 0 || kind == Stop::Zero && n != 0,
            ExprKind::Float(x) => x != 0.0,
            _ => false,
        };
        if known || self.f().raises & kind.bit() == 0 {
            return b;
        }
        let mut ss = vec![];
        let b = self.hold(b, "by", &mut ss);
        let zero = ex(if float { ExprKind::Float(0.0) } else { ExprKind::Int(0) }, b.ty, span);
        let test = ex(ExprKind::Binary(compare, Box::new(b.clone()), Box::new(zero)), BOOL_T, span);
        self.raise_if(test, kind, text(message, span), &mut ss);
        // A block even around a simple value: the test runs after the left operand.
        self.with(ss, b)
    }

    /// `int(x)` of an infinity or nan.
    fn is_finite(&mut self, x: Expr, out: &mut Block) -> Expr {
        let (value, overflow) = (self.f().raises & Stop::Value.bit() != 0, self.f().raises & Stop::Overflow.bit() != 0);
        if !value && !overflow || matches!(x.kind, ExprKind::Float(_)) {
            return x;
        }
        let x = self.hold(x, "x", out);
        let (ty, span) = (x.ty, x.span);
        let two = |op: BinOp, a: &Expr, b: &Expr, ty: TypeId| ex(ExprKind::Binary(op, Box::new(a.clone()), Box::new(b.clone())), ty, span);
        if value {
            let test = two(BinOp::Ne, &x, &x, BOOL_T);
            self.raise_if(test, Stop::Value, text("cannot convert float NaN to integer", span), out);
        }
        if overflow {
            let nothing = two(BinOp::Sub, &x, &x, ty);
            let zero = ex(ExprKind::Float(0.0), ty, span);
            let strange = two(BinOp::Ne, &nothing, &zero, BOOL_T);
            let test = ex(ExprKind::And(Box::new(two(BinOp::Eq, &x, &x, BOOL_T)), Box::new(strange)), BOOL_T, span);
            self.raise_if(test, Stop::Overflow, text("cannot convert float infinity to integer", span), out);
        }
        x
    }

    /// `chr(code)` for a number that is no character.
    fn is_character(&mut self, code: Expr, out: &mut Block) -> Expr {
        if self.f().raises & Stop::Value.bit() == 0 {
            return code;
        }
        let code = self.hold(code, "code", out);
        let span = code.span;
        let against = |op: BinOp, n: i128| ex(ExprKind::Binary(op, Box::new(code.clone()), Box::new(ex(ExprKind::Int(n), code.ty, span))), BOOL_T, span);
        let test = ex(ExprKind::Or(Box::new(against(BinOp::Lt, 0)), Box::new(against(BinOp::Gt, 0x10ffff))), BOOL_T, span);
        self.raise_if(test, Stop::Value, text("chr() arg not in range(0x110000)", span), out);
        code
    }

    /// `ord(c)` for a text that is not one character.
    fn is_one_character(&mut self, c: Expr, out: &mut Block) -> Expr {
        if self.f().raises & Stop::Type.bit() == 0 {
            return c;
        }
        let c = self.hold(c, "c", out);
        let span = c.span;
        let count = bi(Builtin::StrLen, vec![c.clone()], INT_T, span);
        let one = ex(ExprKind::Int(1), INT_T, span);
        let test = ex(ExprKind::Binary(BinOp::Ne, Box::new(count.clone()), Box::new(one)), BOOL_T, span);
        let count = bi(Builtin::IntToStr, vec![count], STR_T, span);
        let message = vec![text("ord() expected a character, but string of length ", span), count, text(" found", span)];
        self.raise_if(test, Stop::Type, concat(message, span), out);
        c
    }

    fn call(&mut self, i: InstId, args: &[TExpr], ty: TypeId, span: Span) -> Expr {
        let f = self.func(i);
        let i = self.canon.get(i.ix()).copied().unwrap_or(i);
        if !self.changes.contains(&i) {
            let args = self.exprs(args);
            return ex(ExprKind::Call(f, args), ty, span);
        }
        let (mut pre, mut post) = (vec![], vec![]);
        let mut xs = vec![self.place(&args[0], &mut pre, &mut post)];
        xs.extend(self.exprs(&args[1..]));
        let call = ex(ExprKind::Call(f, xs), ty, span);
        if pre.is_empty() && post.is_empty() {
            return call;
        }
        // Calls without a value stay the last statement; `effect` puts them in place.
        if ty == UNIT_T {
            pre.push(st(StmtKind::Expr(call), span));
            pre.extend(post);
            let one = ex(ExprKind::Int(0), INT_T, span);
            return self.with(pre, one);
        }
        let l = self.new_local("r", ty);
        pre.push(st(StmtKind::Let(l, Some(call)), span));
        pre.extend(post);
        self.with(pre, ex(ExprKind::Local(l), ty, span))
    }

    fn builtin(&mut self, b: Builtin, args: Vec<Expr>, ty: TypeId, span: Span) -> Expr {
        // `DictGet` cannot tell a missing entry from an entry that is none.
        if b == Builtin::DictGet {
            if let Type::Dict(_, v) = *self.types.get(args[0].ty) {
                if matches!(self.types.get(v), Type::Optional(_)) {
                    let mut ss = vec![];
                    let mut it = args.into_iter();
                    let (Some(d), Some(k)) = (it.next(), it.next()) else { return text("", span) };
                    let d = self.hold(d, "d", &mut ss);
                    let k = self.hold(k, "k", &mut ss);
                    let has = bi(Builtin::DictHas, vec![d.clone(), k.clone()], BOOL_T, span);
                    let get = ex(ExprKind::DictIndex(Box::new(d), Box::new(k)), v, span);
                    let none = ex(ExprKind::None, v, span);
                    let r = ex(ExprKind::Cond(Box::new(has), Box::new(get), Box::new(none)), v, span);
                    return self.with(ss, r);
                }
            }
        }
        if b == Builtin::StrConcat {
            return concat(args, span);
        }
        let mut args = args;
        let mut ss = vec![];
        match (b, args.len()) {
            (Builtin::StrIndex | Builtin::ListRemoveAt, 2) => {
                let i = args.pop().expect("two arguments");
                let xs = args.pop().expect("two arguments");
                let (len, message) = match b {
                    Builtin::StrIndex => (Builtin::StrLen, "string index out of range"),
                    _ => (Builtin::ListLen, POP_RANGE),
                };
                let (xs, i) = self.in_range(xs, i, len, message, span, &mut ss);
                args = vec![xs, i];
            }
            (Builtin::StrChr, 1) => {
                let code = args.pop().expect("one argument");
                args = vec![self.is_character(code, &mut ss)];
            }
            (Builtin::StrOrd, 1) => {
                let c = args.pop().expect("one argument");
                args = vec![self.is_one_character(c, &mut ss)];
            }
            (Builtin::ListPop, 1) => {
                let xs = args.pop().expect("one argument");
                args = vec![self.not_empty(xs, span)];
            }
            _ => {}
        }
        let r = ex(ExprKind::Builtin(b, args), ty, span);
        self.with(ss, r)
    }

    fn closure(&mut self, l: LamId, ty: TypeId, span: Span) -> Expr {
        let uses = self.src.uses.clone();
        let captures: Vec<VarId> = uses.captures.get(&l).cloned().unwrap_or_default();
        let (mut from, mut first) = (vec![], vec![]);
        for v in &captures {
            match self.f().map.get(v) {
                Some(id) => from.push(*id),
                // `expr` calls `term`, and this function, which stands above both, calls `expr`.
                None if uses.vars[v.ix()].closure.is_some() => {
                    let x = self.var(*v, span);
                    let id = self.new_local(&self.src.vars[v.ix()].name.clone(), x.ty);
                    first.push(st(StmtKind::Let(id, Some(x)), span));
                    from.push(id);
                }
                None => {
                    let name = self.src.vars[v.ix()].name.clone();
                    self.bug(span, &format!("captured variable `{name}` has no place"));
                    return ex(ExprKind::None, ty, span);
                }
            }
        }
        let func = match self.src.lam_funcs.get(&l) {
            Some(f) => *f,
            None => {
                let lam = &self.c.lambdas[l.ix()];
                let (name, ret, params, at) = (lam.name.clone(), lam.ret, lam.param_vars.clone(), lam.span);
                let (yields, is_async, origin, called) = (lam.yields(), lam.is_async(), lam.origin.clone(), lam.called.clone());
                let named_as = lam.called_as;
                let ret = self.ty(ret);
                let f = self.reserve(name, vec![], ret, at);
                self.funcs[f.0 as usize].is_closure = true;
                self.funcs[f.0 as usize].called = Some(called);
                if yields || is_async {
                    self.generators.push(f);
                }
                if is_async {
                    self.coroutines.insert(f, LocalId(0));
                }
                self.src.lam_funcs.insert(l, f);
                match self.lams.get(&l).cloned() {
                    Some(b) => self.function(f, Some(l), self.raising.any, &params, &b),
                    None => self.bug(span, "a closure without a body"),
                }
                let captured = &self.funcs[f.0 as usize];
                let has_name = |i: &usize| matches!(self.types.get(captured.locals[captured.captures[*i].0 as usize].ty), Type::Func { .. } | Type::Str);
                let called_as = named_as.and_then(|v| captures.iter().position(|c| *c == v)).filter(has_name);
                let object = captured.captures.first().map(|l| captured.locals[l.0 as usize].ty);
                let wraps = origin.as_deref() == Some(wear_ir::WRAPPER);
                let bound = object.is_some_and(|t| match self.types.get(t) {
                    Type::Class(_) | Type::List(_) | Type::Dict(..) | Type::Set(_) => !wraps,
                    Type::Func { .. } => wraps,
                    _ => false,
                });
                self.funcs[f.0 as usize].called_as = called_as.map(|i| i as u32);
                self.funcs[f.0 as usize].origin = origin.filter(|_| bound || object.is_none() && !wraps).map(|name| wear_ir::Origin { name, bound });
                f
            }
        };
        let closure = ex(ExprKind::Closure { func, captures: from }, ty, span);
        self.with(first, closure)
    }

    /// Runs a generator or coroutine up to its next stop.
    fn next_step(&mut self, a: Expr, step: TypeId) -> Expr {
        let Type::Class(c) = *self.types.get(a.ty) else { return a };
        let span = a.span;
        let f = match self.steppers.iter().find(|s| s.0 == c) {
            Some(s) => s.1,
            None => {
                let f = self.reserve("next element".into(), vec![("it".into(), a.ty)], step, Span::default());
                self.funcs[f.0 as usize].body =
                    vec![st(StmtKind::Return(Some(ex(ExprKind::None, step, Span::default()))), Span::default())];
                self.steppers.push((c, f));
                f
            }
        };
        ex(ExprKind::Call(f, vec![a]), step, span)
    }

    fn step_value(&mut self, a: Expr, ty: TypeId) -> Expr {
        let span = a.span;
        let Type::Optional(inner) = *self.types.get(a.ty) else { return a };
        let x = ex(ExprKind::Unwrap { expr: Box::new(a), checked: false }, inner, span);
        if inner == ty { x } else { ex(ExprKind::TupleField(Box::new(x), 0), ty, span) }
    }

    // -------------------------------------------------------- method calls

    /// Calls a method on an object whose class may override it.
    pub fn method(&mut self, i: InstId, args: Vec<Expr>, ty: TypeId, span: Span) -> Expr {
        let i = self.canon.get(i.ix()).copied().unwrap_or(i);
        let f = self.func(i);
        let direct = |args: Vec<Expr>| ex(ExprKind::Call(f, args), ty, span);
        let inst = &self.c.insts[i.ix()];
        let InstKind::Fn(func) = inst.kind else { return direct(args) };
        let class = inst.params[0];
        let &TyK::Nom(d, _) = self.c.t.kind_ref(class) else { return direct(args) };
        if self.c.d.ty(d).children.is_empty() {
            return direct(args);
        }
        let name = self.c.d.func(func).key();
        let params = inst.params[1..].to_vec();
        // The slot belongs to the topmost class that has this method for these types.
        let mut top = (class, i);
        let mut at = self.c.base_type(class);
        while let Some(b) = at {
            if let Some(j) = self.existing(b, &name, &params) {
                // One that nobody calls on such objects may return something else.
                let result = self.c.insts[j.ix()].ret;
                let result = self.ty(result);
                if self.fits(ty, result) {
                    top = (self.c.t.zonk(b), j);
                }
            }
            at = self.c.base_type(b);
        }
        // The method may be inherited by the class it was found for.
        let owner = self.c.insts[top.1.ix()].params[0];
        let owner = self.c.t.zonk(owner);
        let root = self.ty(owner);
        let types: Vec<TypeId> = params.iter().map(|p| self.ty(*p)).collect();
        let ret = self.c.insts[top.1.ix()].ret;
        let ret = self.ty(ret);
        let next = SlotId(self.slots.len() as u32);
        let root = if self.views.is_empty() { (root, ERROR) } else { (root, owner) };
        let slot = *self.slot_ids.entry((root, name.clone(), types)).or_insert(next);
        if slot == next {
            self.slots.push(SlotInfo { class: owner, method: name, params, ret, first: f });
        }
        let call = ex(ExprKind::CallVirtual(slot, args), ret, span);
        if ret == ty {
            return call;
        }
        ex(ExprKind::Downcast(Box::new(call)), ty, span)
    }

    /// The checked instance of a method for these parameter types, if there is one.
    pub fn existing(&mut self, class: Ty, name: &str, params: &[Ty]) -> Option<InstId> {
        let (f, owner) = self.c.find_method(class, name, Some(params.len()))?;
        let owner = self.c.t.zonk(owner);
        let mut all = vec![owner];
        all.extend(params.iter().map(|p| self.c.t.zonk(*p)));
        let generics = self.c.owner_generics(f, owner).into_iter().map(|g| self.c.t.zonk(g.1)).collect();
        let key = InstKey { func: Some(f), init: None, self_ty: Some(owner), generics, params: all };
        self.c.keys.get(&key).copied()
    }

    /// The implementation of a slot for objects of exactly this class. None if no call can reach it: the checker makes an
    /// override only for the calls of an object that may have this class.
    pub fn implementation(&mut self, slot: usize, class: Ty) -> Option<FuncId> {
        let (name, params, ret) = (self.slots[slot].method.clone(), self.slots[slot].params.clone(), self.slots[slot].ret);
        let i = self.existing(class, &name, &params)?;
        let f = self.func(i);
        let have = self.funcs[f.0 as usize].ret;
        if have == ret {
            return Some(f);
        }
        if !self.fits(have, ret) {
            // No object of this class gets there: that would have been reported.
            return None;
        }
        // An override that returns a subclass gets a wrapper with the type of the slot.
        let inst = &self.c.insts[i.ix()];
        let (types, name, span) = (inst.params.clone(), inst.name.clone(), self.funcs[f.0 as usize].span);
        let params: Vec<(String, TypeId)> = types.iter().enumerate().map(|(i, t)| (format!("a{i}"), self.ty(*t))).collect();
        let args = params.iter().enumerate().map(|(i, p)| ex(ExprKind::Local(LocalId(i as u32)), p.1, span)).collect();
        let g = self.reserve(name, params, ret, span);
        let call = ex(ExprKind::Call(f, args), have, span);
        let value = self.upcast(call, ret);
        self.funcs[g.0 as usize].body = vec![st(StmtKind::Return(Some(value)), span)];
        Some(g)
    }

    // ---------------------------------------------- type-directed operations

    /// The method behind an operation, if the type has one.
    pub fn op_inst(&mut self, op: Op, t: Ty) -> Option<InstId> {
        let t = self.c.t.zonk(t);
        if !self.c.ops.contains_key(&(op, t)) {
            self.c.need(op, t, Span::default());
        }
        self.c.ops.get(&(op, t)).copied().flatten()
    }

    fn op_call(&mut self, i: InstId, args: Vec<Expr>, ty: TypeId, span: Span) -> Expr {
        let types = self.c.insts[i.ix()].params.clone();
        let mut xs = vec![];
        for (a, t) in args.into_iter().zip(types) {
            let t = self.ty(t);
            xs.push(if self.is_class(t) { self.upcast(a, t) } else { a });
        }
        if self.is_class(xs[0].ty) {
            return self.method(i, xs, ty, span);
        }
        ex(ExprKind::Call(self.func(i), xs), ty, span)
    }

    /// Calls the function the compiler writes for this operation and type.
    pub fn synth(&mut self, s: Syn, t: Ty) -> FuncId {
        let t = self.c.t.zonk(t);
        let ty = self.ty(t);
        // Two class types can have the same objects in the IR.
        let key = if self.views.is_empty() { self.checker_type(ty).unwrap_or(t) } else { t };
        if let Some(&f) = self.synth.get(&(s, key)) {
            return f;
        }
        let (what, ret, two) = match s {
            Syn::Eq => ("eq", BOOL_T, true),
            Syn::Lt => ("lt", BOOL_T, true),
            Syn::Hash => ("hash", INT_T, false),
            Syn::Str => ("str", STR_T, false),
            Syn::Repr => ("repr", STR_T, false),
            Syn::KeyHash => ("key_hash", INT_T, false),
            Syn::KeyEq => ("key_eq", BOOL_T, true),
        };
        let mut params = vec![("a".to_string(), ty)];
        if two {
            params.push(("b".to_string(), ty));
        }
        let span = match self.c.t.get(t) {
            TyK::Nom(d, _) => self.c.d.ty(d).span,
            _ => Span::default(),
        };
        let name = format!("{what} {}", self.c.show(t));
        let f = self.reserve(name, params, ret, span);
        self.synth.insert((s, key), f);
        if self.is_class(ty) && matches!(s, Syn::Str | Syn::Repr) {
            self.class_texts.push((s, t, f));
            return f;
        }
        let locals = std::mem::take(&mut self.funcs[f.0 as usize].locals);
        self.fns.push(FnState { lam: None, locals, map: HashMap::default(), captures: vec![], raises: 0, object: None });
        let a = ex(ExprKind::Local(LocalId(0)), ty, span);
        let b = ex(ExprKind::Local(LocalId(1)), ty, span);
        let body = match s {
            Syn::Eq => self.eq_body(a, b, t, span),
            Syn::Lt => self.lt_body(a, b, t, span),
            Syn::Hash => self.hash_body(a, t, span),
            Syn::Str | Syn::Repr => self.text_body(a, t, s, span),
            Syn::KeyEq => {
                let v = self.alike(a, b, t, span);
                vec![st(StmtKind::Return(Some(v)), span)]
            }
            Syn::KeyHash => {
                let h = self.hash_of(a, t);
                let h = match h.kind {
                    ExprKind::Builtin(Builtin::HashInt | Builtin::HashCombine | Builtin::HashFloat | Builtin::HashStr, _) => h,
                    _ => bi(Builtin::HashInt, vec![h], INT_T, span),
                };
                vec![st(StmtKind::Return(Some(h)), span)]
            }
        };
        if let Some(s) = self.fns.pop() {
            self.funcs[f.0 as usize].locals = s.locals;
        }
        self.funcs[f.0 as usize].body = body;
        f
    }

    fn payload(&mut self, t: Ty) -> Option<Ty> {
        match self.c.t.get(t) {
            TyK::Optional(a) => Some(a),
            // `none` alone is an `int?` without a value, see `ty`.
            TyK::NoneT => Some(INT),
            _ => None,
        }
    }

    // ---- equality

    fn eq_of(&mut self, a: Expr, b: Expr, t: Ty, span: Span) -> Expr {
        let k = self.c.t.get(t);
        match &k {
            TyK::Int(_) | TyK::Float(_) | TyK::Bool => ex(ExprKind::Binary(BinOp::Eq, Box::new(a), Box::new(b)), BOOL_T, span),
            TyK::Str => bi(Builtin::StrEq, vec![a, b], BOOL_T, span),
            TyK::Func(..) => bi(Builtin::SameFn, vec![a, b], BOOL_T, span),
            _ => {
                if let Some(i) = self.op_inst(Op::Eq, t) {
                    return self.op_call(i, vec![a, b], BOOL_T, span);
                }
                if self.is_class(a.ty) {
                    return bi(Builtin::RefEq, vec![a, b], BOOL_T, span);
                }
                if self.is_plain_enum(a.ty) {
                    return self.same_tag(a, b, span);
                }
                let f = self.synth(Syn::Eq, t);
                ex(ExprKind::Call(f, vec![a, b]), BOOL_T, span)
            }
        }
    }

    /// Equality of the parts of tuples and dataclasses, and of keys: `(e, 1) == (e, 1)` does not ask `e.__eq__`, and a nan is equal to itself.
    /// `a` and `b` may be computed twice.
    fn alike(&mut self, a: Expr, b: Expr, t: Ty, span: Span) -> Expr {
        let both = |op, x: &Expr, y: &Expr| Box::new(ex(ExprKind::Binary(op, Box::new(x.clone()), Box::new(y.clone())), BOOL_T, span));
        let same = if let &TyK::Float(_) = self.c.t.kind_ref(t) {
            ex(ExprKind::And(both(BinOp::Ne, &a, &a), both(BinOp::Ne, &b, &b)), BOOL_T, span)
        } else if self.is_class(a.ty) && self.op_inst(Op::Eq, t).is_some() {
            let same = bi(Builtin::RefEq, vec![a.clone(), b.clone()], BOOL_T, span);
            let equal = self.eq_of(a, b, t, span);
            return ex(ExprKind::Or(Box::new(same), Box::new(equal)), BOOL_T, span);
        } else {
            return self.eq_of(a, b, t, span);
        };
        let equal = self.eq_of(a, b, t, span);
        ex(ExprKind::Or(Box::new(equal), Box::new(same)), BOOL_T, span)
    }

    fn is_plain_enum(&self, t: TypeId) -> bool {
        matches!(self.types.get(t), Type::Enum(e) if self.enums[e.0 as usize].is_plain())
    }

    fn same_tag(&mut self, a: Expr, b: Expr, span: Span) -> Expr {
        let tag = |x: Expr| Box::new(ex(ExprKind::EnumTag(Box::new(x)), INT_T, span));
        ex(ExprKind::Binary(BinOp::Eq, tag(a), tag(b)), BOOL_T, span)
    }

    /// Parts of a struct or tuple, read from `a`.
    fn parts(&mut self, a: &Expr, t: Ty) -> Vec<(Expr, Ty)> {
        let types: Vec<Ty> = match self.c.t.get(t) {
            TyK::Tuple(ts) => ts.to_vec(),
            _ => self.c.fields(t).into_iter().map(|f| f.1).collect(),
        };
        let tuple = matches!(self.c.t.kind_ref(t), TyK::Tuple(_));
        let mut out = vec![];
        for (i, t) in types.into_iter().enumerate() {
            let ty = self.ty(t);
            let o = Box::new(a.clone());
            let kind = if tuple { ExprKind::TupleField(o, i as u32) } else { ExprKind::Field(o, i as u32) };
            out.push((ex(kind, ty, a.span), t));
        }
        out
    }

    fn all_equal(&mut self, xs: Vec<(Expr, Ty)>, ys: Vec<(Expr, Ty)>, in_tuple: bool, span: Span) -> Expr {
        let mut out: Option<Expr> = None;
        for ((x, t), (y, _)) in xs.into_iter().zip(ys) {
            let e = if in_tuple { self.alike(x, y, t, span) } else { self.eq_of(x, y, t, span) };
            out = Some(match out {
                None => e,
                Some(o) => ex(ExprKind::And(Box::new(o), Box::new(e)), BOOL_T, span),
            });
        }
        out.unwrap_or_else(|| boolean(true, span))
    }

    fn eq_body(&mut self, a: Expr, b: Expr, t: Ty, span: Span) -> Block {
        let ret = |e: Expr| st(StmtKind::Return(Some(e)), span);
        if let Some(inner) = self.payload(t) {
            // Both none, or both there and equal.
            let ty = self.ty(inner);
            let none = |x: &Expr| ex(ExprKind::IsNone(Box::new(x.clone())), BOOL_T, span);
            let get = |x: &Expr| ex(ExprKind::Unwrap { expr: Box::new(x.clone()), checked: false }, ty, span);
            let same = self.eq_of(get(&a), get(&b), inner, span);
            let there = ex(ExprKind::And(Box::new(not(none(&b))), Box::new(same)), BOOL_T, span);
            return vec![st(StmtKind::If(none(&a), vec![ret(none(&b))], vec![ret(there)]), span)];
        }
        if let Type::Enum(e) = *self.types.get(a.ty) {
            let mut out = vec![];
            let differ = not(self.same_tag(a.clone(), b.clone(), span));
            out.push(st(StmtKind::If(differ, vec![ret(boolean(false, span))], vec![]), span));
            for v in 0..self.enums[e.0 as usize].variants.len() {
                let (xs, ys) = (self.variant_parts(&a, t, v), self.variant_parts(&b, t, v));
                if xs.is_empty() {
                    continue;
                }
                let same = self.all_equal(xs, ys, false, span);
                let test = self.has_tag(&a, v, span);
                out.push(st(StmtKind::If(test, vec![ret(same)], vec![]), span));
            }
            out.push(ret(boolean(true, span)));
            return out;
        }
        let (xs, ys) = (self.parts(&a, t), self.parts(&b, t));
        vec![ret(self.all_equal(xs, ys, true, span))]
    }

    fn has_tag(&mut self, a: &Expr, v: usize, span: Span) -> Expr {
        let tag = ex(ExprKind::EnumTag(Box::new(a.clone())), INT_T, span);
        ex(ExprKind::Binary(BinOp::Eq, Box::new(tag), Box::new(ex(ExprKind::Int(v as i128), INT_T, span))), BOOL_T, span)
    }

    fn variant_parts(&mut self, a: &Expr, t: Ty, v: usize) -> Vec<(Expr, Ty)> {
        let types = self.c.variant_fields(t, v);
        let mut out = vec![];
        for (i, t) in types.into_iter().enumerate() {
            let ty = self.ty(t);
            out.push((ex(ExprKind::EnumField(Box::new(a.clone()), v as u32, i as u32), ty, a.span), t));
        }
        out
    }

    // ---- order

    fn lt_of(&mut self, a: Expr, b: Expr, t: Ty, span: Span) -> Expr {
        match self.c.t.get(t) {
            TyK::Int(_) | TyK::Float(_) | TyK::Bool => ex(ExprKind::Binary(BinOp::Lt, Box::new(a), Box::new(b)), BOOL_T, span),
            TyK::Str => self.str_order(BinOp::Lt, a, b, span),
            _ => {
                if let Some(i) = self.op_inst(Op::Lt, t) {
                    return self.op_call(i, vec![a, b], BOOL_T, span);
                }
                let f = self.synth(Syn::Lt, t);
                ex(ExprKind::Call(f, vec![a, b]), BOOL_T, span)
            }
        }
    }

    fn str_order(&mut self, op: BinOp, a: Expr, b: Expr, span: Span) -> Expr {
        let c = bi(Builtin::StrCmp, vec![a, b], INT_T, span);
        ex(ExprKind::Binary(op, Box::new(c), Box::new(ex(ExprKind::Int(0), INT_T, span))), BOOL_T, span)
    }

    /// Tuples: the first pair that differs decides.
    fn lt_body(&mut self, a: Expr, b: Expr, t: Ty, span: Span) -> Block {
        let ret = |e: Expr| st(StmtKind::Return(Some(e)), span);
        let (xs, ys) = (self.parts(&a, t), self.parts(&b, t));
        let n = xs.len();
        let mut out = vec![];
        for (i, ((x, t), (y, _))) in xs.into_iter().zip(ys).enumerate() {
            if i + 1 == n {
                out.push(ret(self.lt_of(x, y, t, span)));
                return out;
            }
            let differ = not(self.alike(x.clone(), y.clone(), t, span));
            let less = self.lt_of(x, y, t, span);
            out.push(st(StmtKind::If(differ, vec![ret(less)], vec![]), span));
        }
        out.push(ret(boolean(false, span)));
        out
    }

    fn compare(&mut self, op: Cmp, a: Expr, b: Expr, t: Ty, span: Span) -> Expr {
        let machine = match op {
            Cmp::Eq => BinOp::Eq,
            Cmp::Ne => BinOp::Ne,
            Cmp::Lt => BinOp::Lt,
            Cmp::Le => BinOp::Le,
            Cmp::Gt => BinOp::Gt,
            Cmp::Ge => BinOp::Ge,
        };
        match self.c.t.get(t) {
            TyK::Int(_) | TyK::Float(_) | TyK::Bool => {
                return ex(ExprKind::Binary(machine, Box::new(a), Box::new(b)), BOOL_T, span);
            }
            TyK::Str if !matches!(op, Cmp::Eq | Cmp::Ne) => return self.str_order(machine, a, b, span),
            _ => {}
        }
        match op {
            Cmp::Eq => return self.eq_of(a, b, t, span),
            Cmp::Ne => return not(self.eq_of(a, b, t, span)),
            Cmp::Lt => return self.lt_of(a, b, t, span),
            _ => {}
        }
        let mut ss = vec![];
        let a = self.hold(a, "a", &mut ss);
        let b = self.hold(b, "b", &mut ss);
        let (x, y) = if matches!(op, Cmp::Le) { (a.clone(), b.clone()) } else { (b.clone(), a.clone()) };
        let mut r = self.lt_of(x, y, t, span);
        if op != Cmp::Gt {
            let e = self.eq_of(a, b, t, span);
            r = ex(ExprKind::Or(Box::new(r), Box::new(e)), BOOL_T, span);
        }
        self.with(ss, r)
    }

    // ---- hashing

    fn hash_of(&mut self, a: Expr, t: Ty) -> Expr {
        let span = a.span;
        match self.c.t.get(t) {
            TyK::Int(_) | TyK::Bool => bi(Builtin::HashInt, vec![a], INT_T, span),
            TyK::Float(_) => bi(Builtin::HashFloat, vec![a], INT_T, span),
            TyK::Str => bi(Builtin::HashStr, vec![a], INT_T, span),
            TyK::Func(..) => bi(Builtin::HashFn, vec![a], INT_T, span),
            _ => {
                if let Some(i) = self.op_inst(Op::Hash, t) {
                    return self.op_call(i, vec![a], INT_T, span);
                }
                if self.is_plain_enum(a.ty) {
                    let tag = ex(ExprKind::EnumTag(Box::new(a)), INT_T, span);
                    return bi(Builtin::HashInt, vec![tag], INT_T, span);
                }
                if self.is_class(a.ty) {
                    return bi(Builtin::HashRef, vec![a], INT_T, span);
                }
                let f = self.synth(Syn::Hash, t);
                ex(ExprKind::Call(f, vec![a]), INT_T, span)
            }
        }
    }

    fn combine(&mut self, seed: i128, xs: Vec<(Expr, Ty)>, span: Span) -> Expr {
        let mut h = ex(ExprKind::Int(seed), INT_T, span);
        for (x, t) in xs {
            let own = self.hash_of(x, t);
            h = bi(Builtin::HashCombine, vec![h, own], INT_T, span);
        }
        h
    }

    fn hash_body(&mut self, a: Expr, t: Ty, span: Span) -> Block {
        let ret = |e: Expr| st(StmtKind::Return(Some(e)), span);
        if let Some(inner) = self.payload(t) {
            let ty = self.ty(inner);
            let none = ex(ExprKind::IsNone(Box::new(a.clone())), BOOL_T, span);
            let get = ex(ExprKind::Unwrap { expr: Box::new(a), checked: false }, ty, span);
            let h = self.combine(1, vec![(get, inner)], span);
            return vec![st(StmtKind::If(none, vec![ret(ex(ExprKind::Int(0), INT_T, span))], vec![ret(h)]), span)];
        }
        if let Type::Enum(e) = *self.types.get(a.ty) {
            let mut out = vec![];
            for v in 0..self.enums[e.0 as usize].variants.len() {
                let xs = self.variant_parts(&a, t, v);
                if xs.is_empty() {
                    continue;
                }
                let h = self.combine(v as i128, xs, span);
                let test = self.has_tag(&a, v, span);
                out.push(st(StmtKind::If(test, vec![ret(h)], vec![]), span));
            }
            let tag = ex(ExprKind::EnumTag(Box::new(a)), INT_T, span);
            out.push(ret(bi(Builtin::HashInt, vec![tag], INT_T, span)));
            return out;
        }
        let xs = self.parts(&a, t);
        vec![ret(self.combine(xs.len() as i128, xs, span))]
    }

    // ---- text

    pub fn text_of(&mut self, op: Op, a: Expr, t: Ty) -> Expr {
        let span = a.span;
        let fixed = |s: &mut Self, a: Expr, what: &str| {
            let v = text(what, span);
            if is_simple(&a) { v } else { s.with(vec![st(StmtKind::Expr(a), span)], v) }
        };
        match self.c.t.get(t) {
            TyK::Int(_) => match a.kind {
                ExprKind::Int(v) => text(&v.to_string(), span),
                _ => bi(Builtin::IntToStr, vec![a], STR_T, span),
            },
            TyK::Float(_) => bi(Builtin::FloatToStr, vec![a], STR_T, span),
            TyK::Bool => match a.kind {
                ExprKind::Bool(v) => text(if v { "true" } else { "false" }, span),
                _ => bi(Builtin::BoolToStr, vec![a], STR_T, span),
            },
            TyK::Str if op == Op::Str => a,
            TyK::NoneT => fixed(self, a, "none"),
            TyK::Func(..) => fixed(self, a, "<function>"),
            TyK::Ptr => fixed(self, a, "<ptr>"),
            TyK::JsVal => fixed(self, a, "<jsval>"),
            _ => {
                let class = self.is_class(a.ty);
                if !class {
                    if let Some(i) = self.op_inst(op, t) {
                        return self.op_call(i, vec![a], STR_T, span);
                    }
                }
                // Only optionals and classes have two different texts.
                let two = class || matches!(self.c.t.kind_ref(t), TyK::Optional(_));
                let f = self.synth(if op == Op::Str && two { Syn::Str } else { Syn::Repr }, t);
                ex(ExprKind::Call(f, vec![a]), STR_T, span)
            }
        }
    }

    fn text_body(&mut self, a: Expr, t: Ty, syn: Syn, span: Span) -> Block {
        let ret = |e: Expr| st(StmtKind::Return(Some(e)), span);
        if let Some(inner) = self.payload(t) {
            let ty = self.ty(inner);
            let none = ex(ExprKind::IsNone(Box::new(a.clone())), BOOL_T, span);
            let get = ex(ExprKind::Unwrap { expr: Box::new(a), checked: false }, ty, span);
            let v = self.text_of(if syn == Syn::Str { Op::Str } else { Op::Repr }, get, inner);
            return vec![st(StmtKind::If(none, vec![ret(text("none", span))], vec![ret(v)]), span)];
        }
        if let Type::Enum(e) = *self.types.get(a.ty) {
            let mut out = vec![];
            for v in 0..self.enums[e.0 as usize].variants.len() {
                let def = self.enums[e.0 as usize].variants[v].clone();
                let xs = self.variant_parts(&a, t, v);
                let mut ps = vec![text(&def.name, span)];
                for (i, ((x, t), f)) in xs.into_iter().zip(&def.fields).enumerate() {
                    let named = !f.name.starts_with('_');
                    let lead = if i == 0 { "(" } else { ", " };
                    ps.push(text(&if named { format!("{lead}{}=", f.name) } else { lead.to_string() }, span));
                    ps.push(self.text_of(Op::Repr, x, t));
                }
                if !def.fields.is_empty() {
                    ps.push(text(")", span));
                }
                let test = self.has_tag(&a, v, span);
                out.push(st(StmtKind::If(test, vec![ret(concat(ps, span))], vec![]), span));
            }
            // The last test always holds.
            if let Some(Stmt { kind: StmtKind::If(_, b, _), .. }) = out.pop() {
                out.extend(b);
            } else {
                out.push(ret(text("", span)));
            }
            return out;
        }
        let xs = self.parts(&a, t);
        let mut ps = vec![];
        let n = xs.len();
        if let TyK::Tuple(_) = self.c.t.get(t) {
            ps.push(text("(", span));
            for (i, (x, t)) in xs.into_iter().enumerate() {
                if i > 0 {
                    ps.push(text(", ", span));
                }
                ps.push(self.text_of(Op::Repr, x, t));
            }
            ps.push(text(if n == 1 { ",)" } else { ")" }, span));
        } else {
            let names: Vec<Name> = self.c.fields(t).into_iter().map(|f| f.0).collect();
            ps.push(text(&format!("{}(", self.plain_name(t)), span));
            for (i, ((x, t), name)) in xs.into_iter().zip(names).enumerate() {
                ps.push(text(&format!("{}{name}=", if i > 0 { ", " } else { "" }), span));
                ps.push(self.text_of(Op::Repr, x, t));
            }
            ps.push(text(")", span));
        }
        vec![ret(concat(ps, span))]
    }

    /// Name without type arguments: `Pair(a=1)`.
    fn plain_name(&self, t: Ty) -> String {
        match self.c.t.kind_ref(t) {
            TyK::Nom(d, _) => self.c.d.ty(*d).name.to_string(),
            _ => self.c.show(t),
        }
    }
}
