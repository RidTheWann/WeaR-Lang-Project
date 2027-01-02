//! Checks the documented invariants of a program: types agree everywhere, every variable is
//! declared before it is used, ids are valid, flags match what the code does. A violation is a bug
//! in the compiler, never in the user's program.

use crate::dump::builtin_info;
use crate::errors::Errors;
use crate::hir::*;
use crate::types::*;
use crate::uses::Uses;
use wear_syntax::map::HashSet;

/// Checks a whole program and returns every problem found (at most 50).
pub fn verify(p: &Program) -> Result<(), Vec<String>> {
    let mut errors = vec![];
    program(p, &mut errors);
    if errors.is_empty() {
        for i in 0..p.funcs.len() {
            Verifier::new(p, FuncId(i as u32), &mut errors).func();
            if errors.len() > 50 {
                break;
            }
        }
        if errors.is_empty() {
            let raises = Errors::new(p, &Uses::new(p)).funcs;
            let missing = p.funcs.iter().zip(raises).filter(|(f, s)| *s != 0 && !f.raises);
            errors.extend(missing.map(|(f, _)| format!("fn {}: may raise but is not marked", f.symbol)));
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

/// Types, tables and signatures.
fn program(p: &Program, errors: &mut Vec<String>) {
    let mut bad = |ok: bool, text: String| {
        if !ok {
            errors.push(text);
        }
    };
    let n = p.types.len() as u32;
    for (id, t) in p.types.iter() {
        let sub: Vec<TypeId> = match t {
            Type::List(a) | Type::Set(a) | Type::Optional(a) => vec![*a],
            Type::Dict(a, b) => vec![*a, *b],
            Type::Tuple(ts) => ts.clone(),
            Type::Func { params, ret } => params.iter().copied().chain([*ret]).collect(),
            _ => vec![],
        };
        let valid = match t {
            Type::Class(c) | Type::Weak(c) => (c.0 as usize) < p.classes.len(),
            Type::Struct(c) => (c.0 as usize) < p.structs.len(),
            Type::Enum(c) => (c.0 as usize) < p.enums.len(),
            Type::Tuple(ts) => !ts.is_empty(),
            _ => true,
        };
        if !valid || sub.iter().any(|s| s.0 >= n) {
            bad(false, format!("type {}: invalid id in {t:?}", id.0));
            return;
        }
        let unit = |s: &TypeId| *s == TypeTable::UNIT;
        let holds_unit = match t {
            Type::Func { params, .. } => params.iter().any(unit),
            _ => sub.iter().any(unit),
        };
        bad(!holds_unit, format!("type {}: contains Unit", id.0));
        if let Type::Optional(a) = t {
            bad(!matches!(p.types.get(*a), Type::Optional(_)), format!("type {}: nested optional", id.0));
        }
    }
    let nf = p.funcs.len() as u32;
    let mut symbols: HashSet<&str> = HashSet::default();
    let all = p
        .classes
        .iter()
        .map(|c| &c.symbol)
        .chain(p.structs.iter().map(|c| &c.symbol))
        .chain(p.enums.iter().map(|c| &c.symbol))
        .chain(p.globals.iter().map(|c| &c.symbol))
        .chain(p.funcs.iter().map(|c| &c.symbol));
    for s in all {
        let valid = !s.is_empty()
            && !s.starts_with(|c: char| c.is_ascii_digit())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        bad(valid, format!("symbol `{s}` is not an identifier"));
        bad(symbols.insert(s), format!("symbol `{s}` is used twice"));
    }
    for (i, c) in p.classes.iter().enumerate() {
        if let Some(b) = c.base {
            // Bases come first, so that backends can emit classes in order.
            bad((b.0 as usize) < i, format!("class {}: its base comes later", c.name));
            if (b.0 as usize) < i {
                let base = &p.classes[b.0 as usize];
                let same = c.fields.len() >= base.fields.len()
                    && base.fields.iter().zip(&c.fields).all(|(a, b)| a.name == b.name && a.ty == b.ty);
                bad(same, format!("class {}: fields do not start with those of {}", c.name, base.name));
            }
        }
        bad(c.vtable.len() == p.slots.len(), format!("class {}: vtable size", c.name));
        for (s, f) in c.vtable.iter().enumerate() {
            let (Some(f), Some(slot)) = (f, p.slots.get(s)) else { continue };
            if f.0 >= nf {
                bad(false, format!("class {}: invalid function in slot {s}", c.name));
                continue;
            }
            let g = &p.funcs[f.0 as usize];
            let params: Vec<TypeId> = g.params.iter().map(|l| g.locals[l.0 as usize].ty).collect();
            bad(
                params.first().is_some_and(|t| matches!(p.types.get(*t), Type::Class(o) if is_subclass(p, ClassId(i as u32), *o)))
                    && params[1..] == slot.params[..]
                    && g.ret == slot.ret,
                format!("class {}: {} does not fit slot {}", c.name, g.symbol, slot.name),
            );
            bad(slot.raises || !g.raises, format!("slot {} does not raise but {} does", slot.name, g.symbol));
        }
        if let Some(d) = c.del {
            bad(d.0 < nf && p.funcs[d.0 as usize].params.len() == 1, format!("class {}: invalid __del__", c.name));
        }
    }
    for f in &p.funcs {
        let ids = f.params.iter().chain(&f.captures).all(|l| (l.0 as usize) < f.locals.len());
        bad(ids, format!("fn {}: invalid local id", f.symbol));
        bad(f.params.iter().enumerate().all(|(i, l)| l.0 as usize == i), format!("fn {}: parameters are not the first locals", f.symbol));
        bad(f.captures.is_empty() || f.is_closure, format!("fn {}: captures but is no closure", f.symbol));
        for l in &f.locals {
            bad(l.ty.0 < n && l.ty != TypeTable::UNIT, format!("fn {}: invalid type of local {}", f.symbol, l.name));
        }
        bad(f.ret.0 < n, format!("fn {}: invalid result type", f.symbol));
    }
    bad(p.main.0 < nf, "invalid main".into());
    if p.main.0 < nf {
        let m = &p.funcs[p.main.0 as usize];
        bad(m.params.is_empty() && m.ret == TypeTable::UNIT && !m.raises, "main has parameters, a result or raises".into());
    }
    bad((p.error_class.0 as usize) < p.classes.len(), "invalid error class".into());
    if let Some(e) = p.classes.get(p.error_class.0 as usize) {
        let ok = e.fields.first().is_some_and(|f| f.name == "message" && f.ty == TypeTable::STR);
        bad(ok, "field 0 of Error is not `message: str`".into());
    }
    if let Some(f) = p.uncaught {
        let ok = p.funcs.get(f.0 as usize).is_some_and(|f| {
            let error = f.params.first().map(|l| p.types.get(f.locals[l.0 as usize].ty));
            f.params.len() == 1 && error == Some(&Type::Class(p.error_class)) && f.ret == TypeTable::UNIT && !f.raises
        });
        bad(ok, "invalid handler of uncaught errors".into());
    }
    for (t, k) in &p.key_ops {
        if t.0 >= n || k.hash.0 >= nf || k.eq.0 >= nf {
            bad(false, "invalid id in key_ops".into());
            continue;
        }
        let sig = |f: FuncId| {
            let f = &p.funcs[f.0 as usize];
            (f.params.iter().map(|l| f.locals[l.0 as usize].ty).collect::<Vec<_>>(), f.ret, f.raises)
        };
        bad(sig(k.hash) == (vec![*t], TypeTable::INT, false), format!("key_ops of {}: hash", p.type_name(*t)));
        bad(sig(k.eq) == (vec![*t, *t], TypeTable::BOOL, false), format!("key_ops of {}: eq", p.type_name(*t)));
    }
    for (id, t) in p.types.iter() {
        if let Type::Dict(k, _) | Type::Set(k) = t {
            let simple = matches!(p.types.get(*k), Type::Int(_) | Type::Float(_) | Type::Bool | Type::Str);
            bad(simple || p.key_ops.contains_key(k), format!("{} has no key_ops", p.type_name(id)));
        }
    }
}

pub fn is_subclass(p: &Program, sub: ClassId, base: ClassId) -> bool {
    let mut at = Some(sub);
    let mut steps = 0;
    while let Some(c) = at {
        if c == base {
            return true;
        }
        steps += 1;
        if steps > p.classes.len() {
            return false;
        }
        at = p.classes[c.0 as usize].base;
    }
    false
}

struct Verifier<'p, 'e> {
    p: &'p Program,
    f: &'p Func,
    errors: &'e mut Vec<String>,
    /// Variables that can be used at this point.
    visible: Vec<bool>,
    declared: Vec<bool>,
    /// Number of enclosing loops that `break` may leave.
    loops: u32,
    /// Inside the statements of a `Block` expression: `return` is not possible.
    in_expr: u32,
    /// Something that may raise occurs outside of a `Try` that catches every error.
    /// Declared without a value and not assigned (yet).
    empty: Vec<bool>,
    read: Vec<bool>,
}

impl<'p, 'e> Verifier<'p, 'e> {
    fn new(p: &'p Program, id: FuncId, errors: &'e mut Vec<String>) -> Self {
        let f = &p.funcs[id.0 as usize];
        let n = f.locals.len();
        Verifier { p, f, errors, visible: vec![false; n], declared: vec![false; n], empty: vec![false; n], read: vec![false; n], loops: 0, in_expr: 0 }
    }

    fn bad(&mut self, text: impl Into<String>) {
        if self.errors.len() <= 50 {
            self.errors.push(format!("fn {}: {}", self.f.symbol, text.into()));
        }
    }

    fn check(&mut self, ok: bool, text: &str, e: &Expr) {
        if !ok {
            let shown = format!("{text} (type {}) in {:.300}", self.p.type_name(e.ty), format!("{:?}", e.kind));
            self.bad(shown);
        }
    }

    fn func(&mut self) {
        for l in self.f.params.iter().chain(&self.f.captures) {
            if self.declared[l.0 as usize] {
                self.bad("a local is declared twice");
            }
            self.declared[l.0 as usize] = true;
            self.visible[l.0 as usize] = true;
        }
        if self.f.self_inout {
            let ok = self.f.params.first().is_some_and(|l| matches!(self.p.types.get(self.local(*l).ty), Type::Struct(_)));
            if !ok {
                self.bad("self_inout without a struct parameter");
            }
        }
        let ends = self.block(&self.f.body);
        if self.f.ret != TypeTable::UNIT && !ends {
            self.bad("the end of the body can be reached without a result");
        }
        for (i, l) in self.f.locals.iter().enumerate() {
            if self.empty[i] && self.read[i] {
                self.bad(format!("local {} is read but never gets a value", l.name));
            }
        }
    }

    fn local(&self, l: LocalId) -> &'p Local {
        &self.f.locals[l.0 as usize]
    }

    fn declare(&mut self, l: LocalId) -> bool {
        if l.0 as usize >= self.f.locals.len() {
            self.bad("invalid local id");
            return false;
        }
        if self.declared[l.0 as usize] {
            let name = &self.local(l).name;
            self.bad(format!("local {name} is declared twice"));
        }
        self.declared[l.0 as usize] = true;
        self.visible[l.0 as usize] = true;
        true
    }

    /// Checks a block; true when its end cannot be reached.
    fn block(&mut self, b: &'p Block) -> bool {
        let before = self.visible.clone();
        let ends = self.stmts(b);
        self.visible = before;
        ends
    }

    fn stmts(&mut self, b: &'p Block) -> bool {
        let mut ends = false;
        for s in b {
            ends |= self.stmt(s);
        }
        ends
    }

    fn cond(&mut self, e: &'p Expr) {
        self.expr(e);
        self.check(e.ty == TypeTable::BOOL, "condition is not a bool", e);
    }

    fn same(&mut self, want: TypeId, e: &'p Expr, what: &str) {
        if e.ty != want {
            let text = format!("{what}: expected {}, found", self.p.type_name(want));
            self.check(false, &text, e);
        }
    }

    fn place(&mut self, e: &'p Expr, assigned: bool) {
        match &e.kind {
            ExprKind::Local(l) => {
                if (l.0 as usize) < self.f.locals.len() {
                    let info = self.local(*l);
                    if assigned && !info.mutated {
                        self.bad(format!("local {} is assigned but not marked", info.name));
                    }
                    if !info.boxed && self.f.captures.contains(l) {
                        self.bad(format!("captured local {} is assigned but not boxed", info.name));
                    }
                }
            }
            ExprKind::Global(_) | ExprKind::Index { .. } | ExprKind::DictIndex(..) => {}
            ExprKind::Field(o, _) => {
                if matches!(self.p.types.get(o.ty), Type::Struct(_)) {
                    self.place(o, assigned);
                }
            }
            ExprKind::TupleField(o, _) => self.place(o, assigned),
            _ => self.check(false, "not a place", e),
        }
    }

    fn stmt(&mut self, s: &'p Stmt) -> bool {
        match &s.kind {
            StmtKind::Let(l, v) => {
                if let Some(v) = v {
                    self.expr(v);
                }
                if self.declare(*l) {
                    self.empty[l.0 as usize] = v.is_none();
                    if let Some(v) = v {
                        self.same(self.local(*l).ty, v, "let");
                    }
                }
                false
            }
            StmtKind::Assign(p, v) => {
                match p.kind {
                    ExprKind::Local(l) if (l.0 as usize) < self.empty.len() => {
                        let old = self.read[l.0 as usize];
                        self.expr(p);
                        self.read[l.0 as usize] = old;
                        self.empty[l.0 as usize] = false;
                    }
                    _ => self.expr(p),
                }
                self.place(p, true);
                self.expr(v);
                self.same(p.ty, v, "assignment");
                false
            }
            StmtKind::OpAssign(p, op, v) => {
                self.expr(p);
                self.place(p, true);
                self.expr(v);
                self.same(p.ty, v, "op-assignment");
                self.check(!op.is_comparison() && self.is_number(p.ty), "op-assignment on a non-number", p);
                false
            }
            StmtKind::StrAppend(p, v) => {
                self.expr(p);
                self.place(p, true);
                self.expr(v);
                self.same(TypeTable::STR, p, "append");
                self.same(TypeTable::STR, v, "append");
                false
            }
            StmtKind::Expr(e) => {
                self.any_expr(e);
                matches!(e.kind, ExprKind::Builtin(Builtin::Panic | Builtin::Exit, _))
            }
            StmtKind::If(c, a, b) => {
                self.cond(c);
                let x = self.block(a);
                let y = self.block(b);
                match c.kind {
                    ExprKind::Bool(true) => x,
                    ExprKind::Bool(false) => y,
                    _ => x && y,
                }
            }
            StmtKind::Loop { cond, body, step } => {
                self.cond(cond);
                self.loops += 1;
                // `continue` jumps to `step`, so nothing declared in the body is visible there.
                self.block(body);
                self.loops -= 1;
                let loops = std::mem::replace(&mut self.loops, 0);
                self.block(step);
                self.loops = loops;
                matches!(cond.kind, ExprKind::Bool(true)) && !breaks(body)
            }
            StmtKind::ForRange { var, start, end, step, body } => {
                for e in [start, end] {
                    self.expr(e);
                    self.same(TypeTable::INT, e, "range bound");
                }
                if *step == 0 {
                    self.bad("range step is 0");
                }
                let before = self.visible.clone();
                if self.declare(*var) && self.local(*var).ty != TypeTable::INT {
                    self.bad("range variable is not an int");
                }
                self.loops += 1;
                self.stmts(body);
                self.loops -= 1;
                self.visible = before;
                false
            }
            StmtKind::Break | StmtKind::Continue => {
                if self.loops == 0 {
                    self.bad("break or continue outside of a loop");
                }
                true
            }
            StmtKind::Return(e) => {
                if self.in_expr > 0 {
                    self.bad("return inside an expression");
                }
                match e {
                    Some(e) => {
                        self.expr(e);
                        self.same(self.f.ret, e, "return");
                    }
                    None if self.f.ret != TypeTable::UNIT => self.bad("return without a value"),
                    None => {}
                }
                true
            }
            StmtKind::Raise(e) => {
                self.expr(e);
                let ok = matches!(self.p.types.get(e.ty), Type::Class(c) if is_subclass(self.p, *c, self.p.error_class));
                self.check(ok, "raise of something else than an error", e);
                true
            }
            StmtKind::Try { body, catches, finally } => {
                let mut ends = self.block(body);
                for c in catches {
                    if c.class.0 as usize >= self.p.classes.len() || !is_subclass(self.p, c.class, self.p.error_class) {
                        self.bad("catch of something else than an error class");
                        continue;
                    }
                    let before = self.visible.clone();
                    if let Some(v) = c.var {
                        if self.declare(v) && *self.p.types.get(self.local(v).ty) != Type::Class(c.class) {
                            self.bad("the catch variable has another type");
                        }
                    }
                    ends &= self.stmts(&c.body);
                    self.visible = before;
                }
                if let Some(f) = finally {
                    let loops = std::mem::replace(&mut self.loops, 0);
                    ends |= self.block(f);
                    self.loops = loops;
                }
                ends
            }
            StmtKind::Print { parts, .. } => {
                for e in parts {
                    self.expr(e);
                    let ok = matches!(self.p.types.get(e.ty), Type::Str | Type::Int(_) | Type::Float(_) | Type::Bool);
                    self.check(ok, "cannot print this directly", e);
                }
                false
            }
            StmtKind::Block(b) => self.block(b),
        }
    }

    fn is_number(&self, t: TypeId) -> bool {
        matches!(self.p.types.get(t), Type::Int(_) | Type::Float(_))
    }

    /// An expression that must have a value.
    fn expr(&mut self, e: &'p Expr) {
        self.any_expr(e);
        self.check(e.ty != TypeTable::UNIT, "expression without a value", e);
    }

    fn use_local(&mut self, l: LocalId) -> Option<&'p Local> {
        if l.0 as usize >= self.f.locals.len() {
            self.bad("invalid local id");
            return None;
        }
        let info = self.local(l);
        if !self.visible[l.0 as usize] {
            self.bad(format!("local {} ({}) is not visible here", info.name, l.0));
        }
        Some(info)
    }

    fn args(&mut self, args: &'p [Expr], params: &[TypeId], what: &str) {
        for a in args {
            self.expr(a);
        }
        if args.len() != params.len() {
            self.bad(format!("{what}: {} arguments for {} parameters", args.len(), params.len()));
            return;
        }
        for (a, t) in args.iter().zip(params) {
            self.same(*t, a, what);
        }
    }

    fn any_expr(&mut self, e: &'p Expr) {
        if e.ty.0 as usize >= self.p.types.len() {
            self.bad("invalid type id");
            return;
        }
        let p = self.p;
        let ty = p.types.get(e.ty);
        match &e.kind {
            ExprKind::Int(v) => self.check(matches!(ty, Type::Int(k) if *v >= (*k).min() && *v <= (*k).max()), "int literal", e),
            ExprKind::Float(_) => self.check(matches!(ty, Type::Float(_)), "float literal", e),
            ExprKind::Bool(_) => self.check(*ty == Type::Bool, "bool literal", e),
            ExprKind::Str(_) => self.check(*ty == Type::Str, "str literal", e),
            ExprKind::None => self.check(matches!(ty, Type::Optional(_) | Type::Class(_)), "none", e),
            ExprKind::Some(a) => {
                self.expr(a);
                self.check(matches!(ty, Type::Optional(t) if *t == a.ty), "some", e);
            }
            ExprKind::Local(l) => {
                if let Some(info) = self.use_local(*l) {
                    self.read[l.0 as usize] = true;
                    self.check(info.ty == e.ty, "type of a local", e);
                }
            }
            ExprKind::Global(g) => match p.globals.get(g.0 as usize) {
                Some(g) => self.check(g.ty == e.ty, "type of a global", e),
                None => self.bad("invalid global id"),
            },
            ExprKind::FuncRef(f) => match p.funcs.get(f.0 as usize) {
                Some(g) => {
                    self.check(!g.is_closure && self.fits(g, ty), "function value", e);
                    self.check(p.any_closure_raises || !g.raises, "function value that raises", e);
                }
                None => self.bad("invalid function id"),
            },
            ExprKind::CurrentClosure => {
                self.check(self.f.is_closure && self.fits(self.f, ty), "current closure", e);
            }
            ExprKind::Closure { func, captures } => {
                let Some(g) = p.funcs.get(func.0 as usize) else { return self.bad("invalid function id") };
                self.check(g.is_closure && self.fits(g, ty), "closure", e);
                self.check(g.captures.len() == captures.len(), "number of captures", e);
                self.check(p.any_closure_raises || !g.raises, "closure that raises", e);
                for (l, inner) in captures.iter().zip(&g.captures) {
                    if let Some(info) = self.use_local(*l) {
                        // The closure may assign it.
                        self.empty[l.0 as usize] = false;
                        let inner = &g.locals[inner.0 as usize];
                        self.check(info.ty == inner.ty && info.boxed == inner.boxed, "captured variable differs", e);
                    }
                }
            }
            ExprKind::Unary(op, a) => {
                self.expr(a);
                let ok = match op {
                    UnOp::Neg => self.is_number(a.ty),
                    UnOp::BitNot => matches!(p.types.get(a.ty), Type::Int(_)),
                    UnOp::Not => a.ty == TypeTable::BOOL,
                };
                self.check(ok && a.ty == e.ty, "unary operator", e);
            }
            ExprKind::Binary(op, a, b) => {
                self.expr(a);
                self.expr(b);
                let t = p.types.get(a.ty);
                let ok = match op {
                    BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => matches!(t, Type::Int(_)),
                    BinOp::Div => matches!(t, Type::Float(_)),
                    _ if op.is_comparison() => matches!(t, Type::Int(_) | Type::Float(_) | Type::Bool),
                    _ => matches!(t, Type::Int(_) | Type::Float(_)),
                };
                let result = if op.is_comparison() { TypeTable::BOOL } else { a.ty };
                self.check(ok && a.ty == b.ty && e.ty == result, "binary operator", e);
            }
            ExprKind::And(a, b) | ExprKind::Or(a, b) => {
                self.cond(a);
                self.cond(b);
                self.check(e.ty == TypeTable::BOOL, "logical operator", e);
            }
            ExprKind::Cond(c, a, b) => {
                self.cond(c);
                self.expr(a);
                self.expr(b);
                self.check(a.ty == e.ty && b.ty == e.ty, "conditional", e);
            }
            ExprKind::Block(ss, v) => {
                let before = self.visible.clone();
                let loops = std::mem::replace(&mut self.loops, 0);
                self.in_expr += 1;
                self.stmts(ss);
                self.expr(v);
                self.in_expr -= 1;
                self.loops = loops;
                self.visible = before;
                self.check(v.ty == e.ty, "block value", e);
            }
            ExprKind::Cast(a) => {
                self.expr(a);
                let prim = |t: &Type| matches!(t, Type::Int(_) | Type::Float(_) | Type::Bool);
                self.check(prim(p.types.get(a.ty)) && prim(ty), "cast", e);
            }
            ExprKind::Upcast(a) => {
                self.expr(a);
                let pair = match (p.types.get(a.ty), ty) {
                    (Type::Optional(x), Type::Optional(y)) => (p.types.get(*x), p.types.get(*y)),
                    // A function that returns a `Dog` is one that returns an `Animal`.
                    (Type::Func { params: ps, ret: x }, Type::Func { params: qs, ret: y }) if ps == qs => (p.types.get(*x), p.types.get(*y)),
                    (x, y) => (x, y),
                };
                self.check(matches!(pair, (Type::Class(x), Type::Class(y)) if is_subclass(p, *x, *y)), "upcast", e);
            }
            ExprKind::Downcast(a) => {
                self.expr(a);
                let ok = matches!((p.types.get(a.ty), ty), (Type::Class(x), Type::Class(y)) if is_subclass(p, *y, *x));
                self.check(ok, "downcast", e);
            }
            ExprKind::IsInstance(a, c) => {
                self.expr(a);
                let ok = (c.0 as usize) < p.classes.len() && matches!(p.types.get(a.ty), Type::Class(x) if is_subclass(p, *c, *x));
                self.check(ok && e.ty == TypeTable::BOOL, "type test", e);
            }
            ExprKind::IsNone(a) => {
                self.expr(a);
                self.check(matches!(p.types.get(a.ty), Type::Optional(_)) && e.ty == TypeTable::BOOL, "none test", e);
            }
            ExprKind::Unwrap { expr, .. } => {
                self.expr(expr);
                self.check(matches!(p.types.get(expr.ty), Type::Optional(t) if *t == e.ty), "unwrap", e);
            }
            ExprKind::Call(f, args) => {
                let Some(g) = p.funcs.get(f.0 as usize) else { return self.bad("invalid function id") };
                let params: Vec<TypeId> = g.params.iter().map(|l| g.locals[l.0 as usize].ty).collect();
                self.args(args, &params, &format!("call of {}", g.symbol));
                self.check(g.ret == e.ty && !g.is_closure, "call result", e);
                if g.self_inout {
                    if let Some(a) = args.first() {
                        self.place(a, true);
                    }
                }
            }
            ExprKind::CallVirtual(s, args) => {
                let Some(slot) = p.slots.get(s.0 as usize) else { return self.bad("invalid slot") };
                let Some((recv, rest)) = args.split_first() else { return self.bad("virtual call without receiver") };
                self.expr(recv);
                let ok = matches!(p.types.get(recv.ty), Type::Class(c) if is_subclass(p, *c, slot.class));
                self.check(ok, "receiver of a virtual call", recv);
                self.args(rest, &slot.params, &format!("virtual call of {}", slot.name));
                self.check(slot.ret == e.ty, "virtual call result", e);
            }
            ExprKind::CallClosure(c, args) => {
                self.expr(c);
                let Type::Func { params, ret } = p.types.get(c.ty) else { return self.check(false, "call of a non-function", c) };
                self.args(args, params, "closure call");
                self.check(*ret == e.ty, "closure call result", e);
            }
            ExprKind::CallExtern(x, args) => {
                let Some(x) = p.externs.get(x.0 as usize) else { return self.bad("invalid extern id") };
                self.args(args, &x.params, &format!("call of extern {}", x.name));
                self.check(x.ret == e.ty, "extern result", e);
            }
            ExprKind::Builtin(b, args) => {
                for a in args {
                    self.expr(a);
                }
                if let Err(why) = self.builtin(*b, args, e.ty) {
                    self.check(false, &why, e);
                }
            }
            ExprKind::New(c) => self.check(*ty == Type::Class(*c), "new", e),
            ExprKind::StructLit(s, args) => {
                let Some(def) = p.structs.get(s.0 as usize) else { return self.bad("invalid struct id") };
                let types: Vec<TypeId> = def.fields.iter().map(|f| f.ty).collect();
                self.args(args, &types, &format!("struct {}", def.name));
                self.check(*ty == Type::Struct(*s), "struct literal", e);
            }
            ExprKind::EnumLit(en, v, args) => {
                let Some(def) = p.enums.get(en.0 as usize).and_then(|d| d.variants.get(*v as usize)) else {
                    return self.bad("invalid enum variant");
                };
                let types: Vec<TypeId> = def.fields.iter().map(|f| f.ty).collect();
                self.args(args, &types, &format!("variant {}", def.name));
                self.check(*ty == Type::Enum(*en), "enum literal", e);
            }
            ExprKind::TupleLit(xs) => {
                let types = if let Type::Tuple(ts) = ty { ts.clone() } else { vec![] };
                self.args(xs, &types, "tuple literal");
            }
            ExprKind::ListLit(xs) => {
                let Type::List(t) = ty else { return self.check(false, "list literal", e) };
                self.args(xs, &vec![*t; xs.len()], "list literal");
            }
            ExprKind::SetLit(xs) => {
                let Type::Set(t) = ty else { return self.check(false, "set literal", e) };
                self.args(xs, &vec![*t; xs.len()], "set literal");
            }
            ExprKind::DictLit(kvs) => {
                let Type::Dict(k, v) = ty else { return self.check(false, "dict literal", e) };
                for (a, b) in kvs {
                    self.expr(a);
                    self.expr(b);
                    self.same(*k, a, "dict key");
                    self.same(*v, b, "dict value");
                }
            }
            ExprKind::Field(o, i) => {
                self.expr(o);
                let field = match p.types.get(o.ty) {
                    Type::Class(c) => p.classes[c.0 as usize].fields.get(*i as usize),
                    Type::Struct(c) => p.structs[c.0 as usize].fields.get(*i as usize),
                    _ => None,
                };
                self.check(field.is_some_and(|f| f.ty == e.ty), "field", e);
            }
            ExprKind::TupleField(o, i) => {
                self.expr(o);
                let ok = matches!(p.types.get(o.ty), Type::Tuple(ts) if ts.get(*i as usize) == Some(&e.ty));
                self.check(ok, "tuple field", e);
            }
            ExprKind::EnumTag(a) => {
                self.expr(a);
                self.check(matches!(p.types.get(a.ty), Type::Enum(_)) && e.ty == TypeTable::INT, "enum tag", e);
            }
            ExprKind::EnumField(a, v, i) => {
                self.expr(a);
                let field = match p.types.get(a.ty) {
                    Type::Enum(c) => p.enums[c.0 as usize].variants.get(*v as usize).and_then(|v| v.fields.get(*i as usize)),
                    _ => None,
                };
                self.check(field.is_some_and(|f| f.ty == e.ty), "enum field", e);
            }
            ExprKind::Index { list, index, .. } => {
                self.expr(list);
                self.expr(index);
                let ok = matches!(p.types.get(list.ty), Type::List(t) if *t == e.ty) && index.ty == TypeTable::INT;
                self.check(ok, "index", e);
            }
            ExprKind::DictIndex(d, k) => {
                self.expr(d);
                self.expr(k);
                let ok = matches!(p.types.get(d.ty), Type::Dict(a, b) if *a == k.ty && *b == e.ty);
                self.check(ok, "dict index", e);
            }
        }
    }

    fn fits(&self, f: &Func, ty: &Type) -> bool {
        let Type::Func { params, ret } = ty else { return false };
        f.ret == *ret
            && f.params.len() == params.len()
            && f.params.iter().zip(params).all(|(l, t)| f.locals[l.0 as usize].ty == *t)
    }

    /// Checks a builtin call against the codes in [`crate::dump::BUILTINS`].
    fn builtin(&mut self, b: Builtin, args: &[Expr], ret: TypeId) -> Result<(), String> {
        let (_, name, params, result) = *builtin_info(b);
        let fail = |what: &str| Err(format!("builtin {name}: {what}"));
        let mut codes: Vec<char> = params.chars().filter(|c| *c != '*').collect();
        if params.ends_with('*') {
            while codes.len() < args.len() {
                codes.push(codes[codes.len() - 1]);
            }
        }
        if codes.len() != args.len() {
            return fail("wrong number of arguments");
        }
        let types = &self.p.types;
        // Element types found so far: T, K, V and the class of C/W.
        let mut vars: [Option<TypeId>; 3] = [None; 3];
        let mut class = None;
        let meet = |vars: &mut [Option<TypeId>; 3], i: usize, t: TypeId| *vars[i].get_or_insert(t) == t;
        let mut one = |c: char, t: TypeId| -> bool {
            let k = types.get(t);
            match (c, k) {
                ('s', Type::Str) | ('i', Type::Int(IntKind::I64)) | ('f', Type::Float(FloatKind::F64)) | ('b', Type::Bool) => true,
                ('n', Type::Int(_) | Type::Bool) | ('x', Type::Float(_)) => true,
                ('L', Type::List(a)) | ('S', Type::Set(a)) => meet(&mut vars, 0, *a),
                ('Z', Type::List(a)) => *a == TypeTable::STR,
                ('B', Type::List(a)) => matches!(types.get(*a), Type::Int(IntKind::U8)),
                ('D', Type::Dict(a, b)) => meet(&mut vars, 1, *a) && meet(&mut vars, 2, *b),
                ('T', _) => meet(&mut vars, 0, t),
                ('K', _) => meet(&mut vars, 1, t),
                ('V', _) => meet(&mut vars, 2, t),
                ('R', Type::List(_) | Type::Dict(..) | Type::Set(_) | Type::Class(_) | Type::Func { .. }) => true,
                ('F', Type::Func { .. }) => true,
                ('R', Type::Optional(t)) => matches!(types.get(*t), Type::Class(_)),
                ('C', Type::Class(c)) | ('W', Type::Weak(c)) => *class.get_or_insert(*c) == *c,
                _ => false,
            }
        };
        for (c, a) in codes.iter().zip(args) {
            if !one(*c, a.ty) {
                return fail("argument type");
            }
        }
        let mut rc = result.chars();
        let code = rc.next().unwrap_or('-');
        let ok = match (code, rc.next()) {
            ('-' | '!', _) => ret == TypeTable::UNIT,
            (c, Some('?')) => matches!(types.get(ret), Type::Optional(t) if one(c, *t)),
            (c, _) => one(c, ret),
        };
        if matches!(b, Builtin::RefEq | Builtin::SameFn) && args[0].ty != args[1].ty {
            return fail("operands of different types");
        }
        if ok { Ok(()) } else { fail("result type") }
    }
}

/// `break` leaves the loop with this body.
fn breaks(b: &Block) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Break => true,
        StmtKind::If(_, a, b) => breaks(a) || breaks(b),
        StmtKind::Try { body, catches, finally } => {
            breaks(body) || catches.iter().any(|c| breaks(&c.body)) || finally.as_ref().is_some_and(breaks)
        }
        StmtKind::Block(b) => breaks(b),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use wear_syntax::source::Span;

    fn expr(kind: ExprKind, ty: TypeId) -> Expr {
        Expr { kind, ty, span: Span::default() }
    }

    fn program(body: Block, locals: Vec<Local>) -> Program {
        Program {
            types: TypeTable::new(),
            classes: vec![Class {
                name: "Error".into(),
                symbol: "Error".into(),
                base: None,
                fields: vec![Field { name: "message".into(), ty: TypeTable::STR }],
                vtable: vec![],
                del: None,
            }],
            structs: vec![],
            enums: vec![],
            globals: vec![],
            funcs: vec![Func {
                name: "main".into(),
                symbol: "main".into(),
                params: vec![],
                captures: vec![],
                ret: TypeTable::UNIT,
                locals,
                body,
                raises: false,
                self_inout: false,
                is_closure: false,
                origin: None,
                called: None,
                called_as: None,
                export: None,
                defaults: vec![],
                span: Span::default(),
            }],
            externs: vec![],
            slots: vec![],
            main: FuncId(0),
            uncaught: None,
            key_ops: BTreeMap::new(),
            error_class: ClassId(0),
            any_closure_raises: false,
            std_modules: vec![],
        }
    }

    fn stmt(kind: StmtKind) -> Stmt {
        Stmt { kind, span: Span::default() }
    }

    #[test]
    fn accepts_and_rejects() {
        let local = Local { name: "x".into(), ty: TypeTable::INT, boxed: false, mutated: false, hidden: false };
        let one = || expr(ExprKind::Int(1), TypeTable::INT);
        let x = || expr(ExprKind::Local(LocalId(0)), TypeTable::INT);
        let good = vec![
            stmt(StmtKind::Let(LocalId(0), Some(one()))),
            stmt(StmtKind::Print { parts: vec![x()], stderr: false }),
        ];
        assert_eq!(verify(&program(good, vec![local.clone()])), Ok(()));
        let early = vec![stmt(StmtKind::Print { parts: vec![x()], stderr: false }), stmt(StmtKind::Let(LocalId(0), Some(one())))];
        assert!(verify(&program(early, vec![local.clone()])).unwrap_err()[0].contains("not visible"));
        let wrong = vec![stmt(StmtKind::Let(LocalId(0), Some(expr(ExprKind::Bool(true), TypeTable::BOOL))))];
        assert!(verify(&program(wrong, vec![local.clone()])).unwrap_err()[0].contains("let"));
        let assigned = vec![stmt(StmtKind::Let(LocalId(0), Some(one()))), stmt(StmtKind::Assign(x(), one()))];
        assert!(verify(&program(assigned, vec![local])).unwrap_err()[0].contains("not marked"));
    }
}
