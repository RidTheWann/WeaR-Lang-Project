//! Whole-program steps after lowering: virtual tables, functions the runtime calls, removal of
//! everything unreachable, and the facts about errors and variables the backends rely on.

use crate::check::{Checker, InstKind, Op};
use crate::draft::{Draft, Live};
use crate::lower::{bi, concat, ex, st, text, Lower, Syn};
use crate::ty::*;
use crate::walk::{walk_expr, walk_stmt, Visit};
use std::collections::BTreeMap;
use wear_ir::errors::Errors;
use wear_ir::uses::{methods, Use, Uses};
use wear_ir::verify::is_subclass;
use wear_ir::walk::{each_expr, each_stmt, Node};
use wear_ir::*;
use wear_syntax::map::{HashMap, HashSet};
use wear_syntax::diag::Diag;
use wear_syntax::name::push_number;
use wear_syntax::source::Span;

/// The value of a literal, as a default that hosts can show and use.
fn literal(e: &wear_syntax::ast::Expr) -> Option<ExprKind> {
    use wear_syntax::ast::ExprKind as Ast;
    Some(match &e.kind {
        Ast::Int(n) => ExprKind::Int(*n as i128),
        Ast::Float(x) => ExprKind::Float(*x),
        Ast::Bool(b) => ExprKind::Bool(*b),
        Ast::Str(s) => ExprKind::Str(s.clone()),
        Ast::None => ExprKind::None,
        Ast::Unary(wear_syntax::ast::UnOp::Neg, x) => match literal(x)? {
            ExprKind::Int(n) => ExprKind::Int(-n),
            ExprKind::Float(x) => ExprKind::Float(-x),
            _ => return None,
        },
        _ => return None,
    })
}

/// Turns a checked program into IR.
pub fn finish(c: &mut Checker, std_modules: Vec<String>) -> Result<Draft, Vec<Diag>> {
    let modules = c.module_insts.clone();
    let (uncaught, at_end) = (c.uncaught, c.at_end);
    let mut exports = vec![];
    for i in 0..c.insts.len() {
        if let (InstKind::Fn(f), false) = (&c.insts[i].kind, c.insts[i].generic) {
            let decl = c.d.func(*f);
            if decl.def.export {
                let defaults = decl.def.params.iter().map(|p| p.default.as_ref().and_then(literal)).collect();
                exports.push((crate::tir::InstId(i as u32), decl.def.name.name.to_string(), defaults));
            }
        }
    }
    let mut l = Lower::new(c);
    let inits: Vec<FuncId> = modules.iter().map(|i| l.func(*i)).collect();
    for (i, name, defaults) in exports {
        let f = l.func(i).0 as usize;
        (l.funcs[f].export, l.funcs[f].defaults) = (Some(name), defaults);
    }
    let uncaught = uncaught.map(|i| l.func(i));
    let at_end = at_end.map(|i| l.func(i));
    let error = l.c.error_type();
    let error = l.ty(error);
    let Type::Class(error_class) = *l.types.get(error) else {
        return Err(vec![Diag::error(Span::default(), "the prelude has no class `Error`", "prelude tidak punya kelas `Error`")]);
    };
    let main = l.reserve("main".into(), vec![], TypeTable::UNIT, Span::default());

    // Everything that is only known from the tables: overrides, texts of classes, `__del__`, hash
    // and equality functions. Each of these can make new functions and classes necessary.
    let mut vtable: HashMap<(usize, ClassId), FuncId> = HashMap::default();
    let mut key_ops: BTreeMap<TypeId, KeyOps> = BTreeMap::new();
    let mut dels: HashMap<ClassId, FuncId> = HashMap::default();
    let (mut slots, mut texts) = (ByClass::default(), ByClass::default());
    loop {
        l.drain();
        let before = (l.funcs.len(), l.made.len(), l.slots.len(), l.types.len());
        for c in l.made.clone() {
            let ty = l.class_ty[c.0 as usize];
            // The program never makes an `async_iter` itself, but its generators get the method from there.
            if let Some(i) = l.c.ops.get(&(Op::Del, ty)).copied().flatten() {
                let f = l.func(i);
                dels.insert(c, f);
            }
            // `check/sending.rs` makes objects of classes that the program may never use: none of those arrives.
            if l.c.unused_class(ty) {
                continue;
            }
            let above = l.c.types_above(ty);
            slots.extend(l.slots[slots.known..].iter().map(|s| l.c.t.zonk(s.class)));
            for s in slots.of(&above) {
                if vtable.contains_key(&(s, c)) {
                    continue;
                }
                if let Some(f) = l.implementation(s, ty) {
                    vtable.insert((s, c), f);
                }
            }
            texts.extend(l.class_texts[texts.known..].iter().map(|t| l.c.t.zonk(t.1)));
            for t in texts.of(&above) {
                if let Some(i) = l.op_inst(text_op(l.class_texts[t].0), ty) {
                    l.func(i);
                }
            }
        }
        for (syn, t, _) in l.class_texts.clone() {
            // The fallback when no object is an instance of a subclass.
            if let Some(i) = l.op_inst(text_op(syn), t) {
                l.func(i);
            }
        }
        for i in 0..l.types.len() {
            let key = match l.types.get(TypeId(i as u32)) {
                Type::Dict(k, _) | Type::Set(k) => *k,
                _ => continue,
            };
            if key_ops.contains_key(&key) || matches!(l.types.get(key), Type::Int(_) | Type::Float(_) | Type::Bool | Type::Str) {
                continue;
            }
            let Some(t) = l.checker_type(key) else { continue };
            let ops = match l.key_types(key) {
                types if types.len() > 1 => l.mixed_key(key, types),
                _ => KeyOps { hash: l.synth(Syn::KeyHash, t), eq: l.synth(Syn::KeyEq, t) },
            };
            key_ops.insert(key, ops);
        }
        if before == (l.funcs.len(), l.made.len(), l.slots.len(), l.types.len()) {
            break;
        }
    }
    for (t, what, f) in std::mem::take(&mut l.views.made) {
        l.funcs[f.0 as usize].body = l.answer(t, what, f);
    }
    let (mut below, mut known): (HashMap<Ty, Vec<ClassId>>, usize) = (HashMap::default(), 0);
    for (syn, t, f) in std::mem::take(&mut l.class_texts) {
        while let Some(c) = l.made.get(known).copied() {
            let ty = l.class_ty[c.0 as usize];
            if !l.c.unused_class(ty) {
                l.c.types_above(ty).into_iter().for_each(|t| below.entry(t).or_default().push(c));
            }
            known += 1;
        }
        let t = l.c.t.zonk(t);
        let body = class_text(&mut l, syn, t, below.get(&t).map_or(&[], |c| &c[..]), f);
        l.funcs[f.0 as usize].body = body;
    }
    if !l.diags.is_empty() {
        return Err(std::mem::take(&mut l.diags));
    }

    let mut classes = std::mem::take(&mut l.classes);
    for (c, f) in &dels {
        classes[c.0 as usize].del = Some(*f);
    }
    let mut slots = vec![];
    for i in 0..l.slots.len() {
        let class = l.ty(l.slots[i].class);
        let Type::Class(class) = *l.types.get(class) else { continue };
        let (params, name, ret) = (l.slots[i].params.clone(), l.slots[i].method.to_string(), l.slots[i].ret);
        let params = params.into_iter().map(|p| l.ty(p)).collect();
        slots.push(Slot { name, class, params, ret, raises: false });
    }
    for c in &mut classes {
        c.vtable = vec![None; slots.len()];
    }
    for ((s, c), f) in &vtable {
        classes[c.0 as usize].vtable[*s] = Some(*f);
    }
    let mut defaults: Vec<FuncId> = l.slots.iter().map(|s| s.first).collect();
    let mut p = Program {
        types: std::mem::take(&mut l.types),
        classes,
        structs: std::mem::take(&mut l.structs),
        enums: std::mem::take(&mut l.enums),
        globals: std::mem::take(&mut l.globals),
        funcs: std::mem::take(&mut l.funcs),
        externs: std::mem::take(&mut l.externs),
        slots,
        main,
        uncaught: None,
        key_ops,
        error_class,
        any_closure_raises: false,
        std_modules,
    };
    let call = |f: FuncId, args: Vec<Expr>| ex(ExprKind::Call(f, args), TypeTable::UNIT, Span::default());
    let start: Block = inits
        .iter()
        .chain(&at_end)
        .filter(|f| !p.funcs[f.0 as usize].body.is_empty())
        .map(|f| st(StmtKind::Expr(call(*f, vec![])), Span::default()))
        .collect();
    p.funcs[main.0 as usize].body = start;
    let made = crate::generators::Generators {
        all: std::mem::take(&mut l.generators),
        steppers: std::mem::take(&mut l.steppers),
        coroutines: std::mem::take(&mut l.coroutines),
    };
    crate::generators::expand(&mut p, made, &mut defaults, l.c.target == crate::Target::Js);
    let mut uses = Uses::new(&p);
    direct_calls(&mut p, &mut uses, &defaults);
    exit_handlers(&mut p, &mut uses);
    raising(&mut p, &uses);
    if p.funcs[main.0 as usize].raises {
        // Nothing may escape: the prelude prints what is left over and ends the program.
        if let Some(handler) = uncaught {
            let f = &mut p.funcs[main.0 as usize];
            f.locals.push(Local { name: "e".into(), ty: error, boxed: false, mutated: false, hidden: false });
            let e = ex(ExprKind::Local(LocalId(0)), error, Span::default());
            let report = st(StmtKind::Expr(call(handler, vec![e])), Span::default());
            let body = std::mem::take(&mut f.body);
            let catches = vec![Catch { class: error_class, var: Some(LocalId(0)), body: vec![report] }];
            f.body = vec![st(StmtKind::Try { body, catches, finally: None }, Span::default())];
            uses.update(&p, main.0 as usize);
        }
    }
    p.uncaught = uncaught.filter(|_| host_sees_errors(&p));
    let mut live = Live::trim(&mut p, &mut uses);
    if unused_globals(&mut p, &mut uses) {
        let empty: Vec<bool> = p.funcs.iter().map(|f| f.body.is_empty()).collect();
        let calls_nothing = |s: &Stmt| matches!(&s.kind, StmtKind::Expr(Expr { kind: ExprKind::Call(f, _), .. }) if empty[f.0 as usize]);
        let start = &mut p.funcs[main.0 as usize].body;
        match &mut start[..] {
            [Stmt { kind: StmtKind::Try { body, .. }, .. }] => body.retain(|s| !calls_nothing(s)),
            _ => start.retain(|s| !calls_nothing(s)),
        }
        uses.update(&p, main.0 as usize);
        live = Live::trim(&mut p, &mut uses);
    }
    local_globals(&mut p, &mut uses, &mut live);
    for (i, g) in p.globals.iter_mut().enumerate() {
        g.needs_check = live.globals[i]
            && !matches!(
                p.types.get(g.ty),
                Type::Int(_) | Type::Float(_) | Type::Bool | Type::Str | Type::List(_) | Type::Dict(..) | Type::Set(_) | Type::Optional(_)
            );
    }
    checked_globals(&mut p, &uses);
    raising(&mut p, &uses);
    mutations(&mut p, &uses);
    symbols(&mut p, &live);
    let problems = quiet_functions(&p, &uses);
    if problems.is_empty() { Ok(Draft { program: p, uses, live }) } else { Err(problems) }
}

/// Errors can leave functions that the program gives to the host: callbacks and exports.
fn host_sees_errors(p: &Program) -> bool {
    let takes_function = |x: &Extern| x.params.iter().any(|t| matches!(p.types.get(*t), Type::Func { .. }));
    p.any_closure_raises && p.externs.iter().any(takes_function) || p.funcs.iter().any(|f| f.raises && f.export.is_some())
}

fn text_op(s: Syn) -> Op {
    if s == Syn::Str { Op::Str } else { Op::Repr }
}

/// The places of a table that grows, by the class that they are for.
#[derive(Default)]
struct ByClass {
    known: usize,
    places: HashMap<Ty, Vec<usize>>,
}

impl ByClass {
    /// `new`: the classes of the places after those that are known.
    fn extend(&mut self, new: impl Iterator<Item = Ty>) {
        for class in new {
            self.places.entry(class).or_default().push(self.known);
            self.known += 1;
        }
    }

    /// The places for these classes, in order.
    fn of(&self, classes: &[Ty]) -> Vec<usize> {
        let mut all: Vec<usize> = classes.iter().filter_map(|c| self.places.get(c)).flatten().copied().collect();
        all.sort_unstable();
        all
    }
}

/// `str(x)` of an object: the most derived class with an own text method decides. `below`: the classes with objects that
/// are `t` or below it.
fn class_text(l: &mut Lower, syn: Syn, t: Ty, below: &[ClassId], f: FuncId) -> Block {
    let op = text_op(syn);
    let ty = l.ty(t);
    let span = l.funcs[f.0 as usize].span;
    let a = ex(ExprKind::Local(LocalId(0)), ty, span);
    let mut found: Vec<(usize, ClassId, crate::tir::InstId)> = vec![];
    for &c in below {
        if let Some(i) = l.op_inst(op, l.class_ty[c.0 as usize]) {
            let mut depth = 0;
            let mut at = l.classes[c.0 as usize].base;
            while let Some(b) = at {
                depth += 1;
                at = l.classes[b.0 as usize].base;
            }
            found.push((depth, c, i));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let own = l.op_inst(op, t);
    let ret = |e: Expr| st(StmtKind::Return(Some(e)), span);
    let mut out = vec![];
    // An object of another class is none of type `t`.
    let own = own.filter(|_| !l.is_viewed(t) || found.len() < 2);
    let uniform = own.is_some() && found.iter().all(|f| Some(f.2) == own);
    if !uniform {
        for (_, c, i) in found {
            let class = l.types.intern(Type::Class(c));
            let test = ex(ExprKind::IsInstance(Box::new(a.clone()), c), TypeTable::BOOL, span);
            let x = if class == ty { a.clone() } else { l.convert(a.clone(), class) };
            let v = text_call(l, i, x, span);
            if class == ty {
                out.push(ret(v));
                return out;
            }
            out.push(st(StmtKind::If(test, vec![ret(v)], vec![]), span));
        }
    }
    out.push(ret(match own {
        Some(i) => text_call(l, i, a, span),
        None => {
            let name = bi(Builtin::ClassName, vec![a], TypeTable::STR, span);
            concat(vec![text("<", span), name, text(">", span)], span)
        }
    }));
    out
}

fn text_call(l: &mut Lower, i: crate::tir::InstId, x: Expr, span: Span) -> Expr {
    let this = l.c.insts[i.ix()].params[0];
    let this = l.ty(this);
    let x = l.upcast(x, this);
    let f = l.func(i);
    ex(ExprKind::Call(f, vec![x]), TypeTable::STR, span)
}

// --------------------------------------------------------------- virtual calls

/// Calls that can reach only one method become direct calls.
fn direct_calls(p: &mut Program, uses: &mut Uses, defaults: &[FuncId]) {
    struct Direct<'a> {
        p: &'a Program,
        methods: &'a [Vec<(ClassId, FuncId)>],
        defaults: &'a [FuncId],
    }
    impl Visit for Direct<'_> {
        fn expr(&mut self, e: &mut Expr) {
            walk_expr(self, e);
            let ExprKind::CallVirtual(slot, args) = &mut e.kind else { return };
            let Type::Class(class) = *self.p.types.get(args[0].ty) else { return };
            let mut found: Option<FuncId> = None;
            for (_, f) in self.methods[slot.0 as usize].iter().filter(|(c, _)| is_subclass(self.p, *c, class)) {
                if found.is_some_and(|g| g != *f) {
                    return;
                }
                found = Some(*f);
            }
            // Without any object the call never happens, but it still needs a target.
            let f = found.unwrap_or(self.defaults[slot.0 as usize]);
            let g = &self.p.funcs[f.0 as usize];
            let this = g.locals[0].ty;
            let mut args = std::mem::take(args);
            if args[0].ty != this {
                let Type::Class(target) = *self.p.types.get(this) else { return };
                let (span, old) = (args[0].span, args.remove(0));
                let old = Box::new(old);
                let up = is_subclass(self.p, class, target);
                let kind = if up { ExprKind::Upcast(old) } else { ExprKind::Downcast(old) };
                args.insert(0, ex(kind, this, span));
            }
            if g.ret == e.ty {
                e.kind = ExprKind::Call(f, args);
            } else {
                let call = ex(ExprKind::Call(f, args), g.ret, e.span);
                e.kind = ExprKind::Upcast(Box::new(call));
            }
        }
    }
    let methods = methods(p);
    for f in 0..p.funcs.len() {
        if uses.of(f).iter().any(|u| matches!(u, Use::Virtual(_))) {
            let mut body = std::mem::take(&mut p.funcs[f].body);
            Direct { p, methods: &methods, defaults }.block(&mut body);
            p.funcs[f].body = body;
            uses.update(p, f);
        }
    }
}

// --------------------------------------------------------------------- errors

/// What `main` calls: the top-level code of the modules, in this order.
fn module_starts(p: &Program) -> Vec<FuncId> {
    let mut body = &p.funcs[p.main.0 as usize].body[..];
    if let [Stmt { kind: StmtKind::Try { body: inner, .. }, .. }] = body {
        body = inner;
    }
    let mut out = vec![];
    each_expr(Node::Block(body), &mut |e| match e.kind {
        ExprKind::Call(f, _) if !out.contains(&f) => out.push(f),
        _ => {}
    });
    out
}

/// Finds the functions that may end with an error.
fn raising(p: &mut Program, uses: &Uses) {
    let e = Errors::new(p, uses);
    let (funcs, slots, closures) = (e.funcs, e.slots, e.closures);
    p.funcs.iter_mut().zip(funcs).for_each(|(f, s)| f.raises = s != 0);
    p.slots.iter_mut().zip(slots).for_each(|(x, s)| x.raises = s != 0);
    p.any_closure_raises = closures != 0;
}

/// The checker puts `except SystemExit: raise` before every `except Exception`, and the same for
/// `KeyboardInterrupt`. Removes it where no such error can leave the body of the `try`.
fn exit_handlers(p: &mut Program, uses: &mut Uses) {
    crate::scan::EXITS.iter().for_each(|name| exit_handler(p, uses, name));
}

fn exit_handler(p: &mut Program, uses: &mut Uses, name: &str) {
    let Some(exit) = p.classes.iter().position(|c| c.name == name) else { return };
    let exit = ClassId(exit as u32);
    let again = |c: &Catch| matches!(&c.body[..], [Stmt { kind: StmtKind::Raise(e), .. }] if matches!(e.kind, ExprKind::Local(v) if Some(v) == c.var));
    let mut found: Vec<(usize, &Stmt, &Block, usize)> = vec![];
    for (i, f) in p.funcs.iter().enumerate().filter(|(i, _)| uses.tries(*i)) {
        each_stmt(Node::Block(&f.body), &mut |s| {
            if let StmtKind::Try { body, catches, .. } = &s.kind {
                let at = catches.iter().position(|c| c.class == exit && again(c)).filter(|_| catches.len() > 1);
                found.extend(at.map(|at| (i, s, body, at)));
            }
        });
    }
    if found.is_empty() {
        return;
    }
    let e = Errors::new(p, uses);
    found.retain(|(_, _, body, _)| e.block(body) & e.raised(exit) == 0);
    let mut funcs: Vec<usize> = found.iter().map(|f| f.0).collect();
    funcs.dedup();
    let useless: HashMap<*const Stmt, usize> = found.into_iter().map(|(_, s, _, at)| (s as *const Stmt, at)).collect();
    struct Drop(HashMap<*const Stmt, usize>);
    impl Visit for Drop {
        fn stmt(&mut self, s: &mut Stmt) {
            walk_stmt(self, s);
            let at: *const Stmt = s;
            if let (Some(i), StmtKind::Try { catches, .. }) = (self.0.get(&at), &mut s.kind) {
                catches.remove(*i);
            }
        }
    }
    let mut d = Drop(useless);
    for f in funcs {
        d.block(&mut p.funcs[f].body);
        uses.update(p, f);
    }
}

/// The runtime calls these where nobody could catch an error.
fn quiet_functions(p: &Program, uses: &Uses) -> Vec<Diag> {
    let mut out: Vec<Diag> = vec![];
    if p.key_ops.is_empty() && p.classes.iter().all(|c| c.del.is_none()) {
        return out;
    }
    let errors = Errors::new(p, uses);
    let mut report = |f: FuncId, name: &str, en: &str, id: &str| {
        let (left, f) = (errors.funcs[f.0 as usize], &p.funcs[f.0 as usize]);
        if left != 0 {
            let which = errors.names(left).join("`, `");
            out.push(
                Diag::error(f.span, format!("{en} must not raise errors: `{name}` can raise `{which}`"), format!("{id} tidak boleh melempar galat: `{name}` bisa melempar `{which}`"))
                    .help("catch the errors inside it", "tangkap galatnya di dalamnya"),
            );
        }
    };
    for k in p.key_ops.values() {
        // `key_eq Point`
        let class = |f: FuncId| p.funcs[f.0 as usize].name.split_once(' ').map_or("", |n| n.1).to_string();
        report(k.hash, &format!("{}.__hash__", class(k.hash)), "hashing a dict key or set element", "hash kunci dict atau elemen set");
        report(k.eq, &format!("{}.__eq__", class(k.eq)), "comparing dict keys or set elements", "perbandingan kunci dict atau elemen set");
    }
    for c in &p.classes {
        if let Some(d) = c.del {
            report(d, &p.funcs[d.0 as usize].name, "`__del__`", "`__del__`");
        }
    }
    out
}

// -------------------------------------------------------------------- globals

/// Removes top-level variables that are filled in but never read, such as the tables of library
/// modules. True when something was removed.
fn unused_globals(p: &mut Program, uses: &mut Uses) -> bool {
    let mut any = false;
    loop {
        let mut count = vec![0u32; p.globals.len()];
        uses.all().for_each(|u| if let Use::Global(g) = u { count[g.0 as usize] += 1 });
        let types = &p.types;
        let mut changed = vec![];
        for (i, f) in p.funcs.iter_mut().enumerate() {
            if !uses.of(i).iter().any(|u| matches!(u, Use::Global(_))) {
                continue;
            }
            let before = f.body.len();
            f.body.retain(|s| {
                let StmtKind::Assign(Expr { kind: ExprKind::Global(g), .. }, v) = &s.kind else { return true };
                count[g.0 as usize] > 1 || !is_harmless(types, v)
            });
            if f.body.len() < before {
                changed.push(i);
            }
        }
        if changed.is_empty() {
            return any;
        }
        changed.into_iter().for_each(|f| uses.update(p, f));
        any = true;
    }
}

/// Computing the value neither runs other code nor panics.
fn is_harmless(t: &TypeTable, e: &Expr) -> bool {
    let all = |xs: &[Expr]| xs.iter().all(|x| is_harmless(t, x));
    match &e.kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::None
        | ExprKind::Global(_)
        | ExprKind::Local(_)
        | ExprKind::FuncRef(_) => true,
        ExprKind::Some(a) | ExprKind::Unary(UnOp::Not, a) => is_harmless(t, a),
        ExprKind::Unary(_, a) => matches!(t.get(a.ty), Type::Float(_)) && is_harmless(t, a),
        ExprKind::Binary(_, a, b) => matches!(t.get(a.ty), Type::Float(_)) && is_harmless(t, a) && is_harmless(t, b),
        ExprKind::ListLit(xs) | ExprKind::TupleLit(xs) | ExprKind::StructLit(_, xs) | ExprKind::EnumLit(_, _, xs) => all(xs),
        ExprKind::DictLit(kvs) => kvs.is_empty(),
        ExprKind::SetLit(xs) => xs.is_empty(),
        _ => false,
    }
}

/// Top-level variables that no function uses are ordinary locals of the top-level code.
fn local_globals(p: &mut Program, uses: &mut Uses, live: &mut Live) {
    let mut users: Vec<Vec<usize>> = vec![vec![]; p.globals.len()];
    let mut called = vec![0u32; p.funcs.len()];
    for f in 0..p.funcs.len() {
        for u in uses.of(f) {
            match u {
                Use::Global(g) if users[g.0 as usize].last() != Some(&f) => users[g.0 as usize].push(f),
                Use::Call(g) => called[g.0 as usize] += 1,
                _ => {}
            }
        }
    }
    // Functions `main` calls without arguments: the top-level code of the modules.
    let once: HashSet<usize> = module_starts(p).into_iter().map(|f| f.0 as usize).collect();
    let mut moved: BTreeMap<usize, HashMap<GlobalId, LocalId>> = BTreeMap::new();
    for (g, users) in users.iter().enumerate() {
        let [f] = users[..] else { continue };
        if once.contains(&f) && called[f] == 1 && !p.funcs[f].is_closure {
            live.globals[g] = false;
            let (f, g, info) = (f, GlobalId(g as u32), &p.globals[g]);
            let locals = &mut p.funcs[f].locals;
            moved.entry(f).or_default().insert(g, LocalId(locals.len() as u32));
            locals.push(Local { name: info.name.clone(), ty: info.ty, boxed: false, mutated: false, hidden: false });
        }
    }
    for (f, locals) in moved {
        let body = std::mem::take(&mut p.funcs[f].body);
        let mut moving = Moving { locals, declared: HashSet::default(), first: vec![] };
        let mut out = Vec::with_capacity(body.len() + moving.locals.len());
        for mut s in body {
            let target = if let StmtKind::Assign(Expr { kind: ExprKind::Global(g), .. }, _) = s.kind { Some(g) } else { None };
            moving.stmt(&mut s);
            // Every variable is declared in front of the first statement that has it, or by this statement.
            moving.first.sort_by_key(|(g, ..)| *g);
            for (g, l, times) in moving.first.drain(..) {
                if target == Some(g) && times == 1 {
                    let StmtKind::Assign(_, v) = &mut s.kind else { continue };
                    s.kind = StmtKind::Let(l, Some(std::mem::replace(v, text("", s.span))));
                } else {
                    let zero = natural(&p.types, p.globals[g.0 as usize].ty, s.span);
                    out.push(st(StmtKind::Let(l, zero), s.span));
                }
            }
            out.push(s);
        }
        p.funcs[f].body = out;
        uses.update(p, f);
    }
}

/// Puts locals in the place of globals.
struct Moving {
    locals: HashMap<GlobalId, LocalId>,
    declared: HashSet<GlobalId>,
    /// The variables that the statement has and none before it, and how often it has them.
    first: Vec<(GlobalId, LocalId, u32)>,
}

impl Visit for Moving {
    fn expr(&mut self, e: &mut Expr) {
        if let ExprKind::Global(g) = e.kind {
            if let Some(l) = self.locals.get(&g) {
                e.kind = ExprKind::Local(*l);
                if self.declared.insert(g) {
                    self.first.push((g, *l, 1));
                } else if let Some(f) = self.first.iter_mut().find(|f| f.0 == g) {
                    f.2 += 1;
                }
            }
            return;
        }
        walk_expr(self, e);
    }
}

/// Value a variable has before its first assignment, for cheap types.
pub fn natural(t: &TypeTable, ty: TypeId, span: Span) -> Option<Expr> {
    let kind = match t.get(ty) {
        Type::Int(_) => ExprKind::Int(0),
        Type::Float(_) => ExprKind::Float(0.0),
        Type::Bool => ExprKind::Bool(false),
        Type::Str => ExprKind::Str("".into()),
        Type::Optional(_) => ExprKind::None,
        _ => return None,
    };
    Some(ex(kind, ty, span))
}

/// Drops the check of globals that are assigned before anything that could read them runs.
fn checked_globals(p: &mut Program, uses: &Uses) {
    if !p.globals.iter().any(|g| g.needs_check) {
        return;
    }
    let values = uses.all().filter_map(|u| if let Use::Value(f) = u { Some(f) } else { None });
    let mut values: HashSet<FuncId> = values.collect();
    values.extend(p.funcs.iter().enumerate().filter(|(_, f)| f.export.is_some()).map(|(i, _)| FuncId(i as u32)));
    // Functions the runtime may call at any time. Objects may be released, which runs `__del__`.
    let mut todo: Vec<FuncId> = p.classes.iter().filter_map(|c| c.del).chain(p.key_ops.values().flat_map(|k| [k.hash, k.eq])).collect();
    let mut methods = methods(p);
    let mut reached: HashSet<FuncId> = HashSet::default();
    let mut early: HashSet<GlobalId> = HashSet::default();
    let mut safe: HashSet<GlobalId> = HashSet::default();
    let mut reach = |start: &[Use], safe: &HashSet<GlobalId>, early: &mut HashSet<GlobalId>| {
        // What was reached once says nothing new later.
        let mut add = |found: &[Use], todo: &mut Vec<FuncId>| {
            for u in found {
                match u {
                    Use::Call(f) => todo.push(*f),
                    Use::Virtual(s) => todo.extend(std::mem::take(&mut methods[s.0 as usize]).into_iter().map(|m| m.1)),
                    Use::Closure | Use::Extern(_) => todo.extend(values.drain()),
                    _ => {}
                }
            }
        };
        let globals = |found: &[Use]| -> Vec<GlobalId> { found.iter().filter_map(|u| if let Use::Global(g) = u { Some(*g) } else { None }).collect() };
        early.extend(globals(start).into_iter().filter(|g| !safe.contains(g)));
        add(start, &mut todo);
        while let Some(f) = todo.pop() {
            if reached.insert(f) {
                early.extend(globals(uses.of(f.0 as usize)));
                add(uses.of(f.0 as usize), &mut todo);
            }
        }
    };
    for f in module_starts(p) {
        for s in &p.funcs[f.0 as usize].body {
            if let StmtKind::Assign(Expr { kind: ExprKind::Global(g), .. }, v) = &s.kind {
                reach(&Uses::within(p, Node::Expr(v)), &HashSet::default(), &mut early);
                if !early.contains(g) {
                    safe.insert(*g);
                }
                continue;
            }
            // A `return` or an error at the top level ends the whole program.
            reach(&Uses::within(p, Node::Block(std::slice::from_ref(s))), &safe, &mut early);
        }
    }
    for g in safe {
        p.globals[g.0 as usize].needs_check = false;
    }
}

// ------------------------------------------------------------------ variables

fn mutations(p: &mut Program, uses: &Uses) {
    for (i, f) in p.funcs.iter_mut().enumerate() {
        for u in uses.of(i) {
            if let Use::Change(l) = u {
                f.locals[l.0 as usize].mutated = true;
            }
        }
    }
}

// ---------------------------------------------------------------------- names

/// Readable identifiers that are valid and unique in C and JavaScript.
fn symbols(p: &mut Program, live: &Live) {
    let mut n = 0;
    let mut name = |s: &str| {
        let mut out = String::with_capacity(s.len().min(48) + 8);
        for c in s.chars() {
            if c.is_ascii_alphanumeric() {
                out.push(c);
            } else if !out.ends_with('_') && !out.is_empty() {
                out.push('_');
            }
            if out.len() >= 48 {
                break;
            }
        }
        out.truncate(out.trim_end_matches('_').len());
        if !out.starts_with(|c: char| c.is_ascii_alphabetic()) {
            out.insert(0, 'v');
        }
        n += 1;
        out.push('_');
        push_number(&mut out, n);
        out
    };
    p.classes.iter_mut().for_each(|c| c.symbol = name(&c.name));
    p.structs.iter_mut().for_each(|c| c.symbol = name(&c.name));
    p.enums.iter_mut().for_each(|c| c.symbol = name(&c.name));
    p.globals.iter_mut().zip(&live.globals).filter(|(_, l)| **l).for_each(|(c, _)| c.symbol = name(&c.name));
    p.funcs.iter_mut().zip(&live.funcs).filter(|(_, l)| **l).for_each(|(c, _)| c.symbol = name(&c.name));
}
