//! Whole-program steps after lowering: virtual tables, functions the runtime calls, removal of
//! everything unreachable, and the facts about errors and variables the backends rely on.

use crate::check::{Checker, InstKind, Op};
use crate::lower::{bi, concat, ex, st, text, Lower, Syn};
use crate::ty::*;
use crate::walk::{walk_expr, walk_stmt, Visit};
use std::collections::BTreeMap;
use wear_syntax::map::{HashMap, HashSet};
use wear_ir::errors::{function_values, Errors};
use wear_ir::verify::is_subclass;
use wear_ir::walk::{each_expr, each_stmt, Node};
use wear_ir::*;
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
pub fn finish(c: &mut Checker, std_modules: Vec<String>) -> Result<Program, Vec<Diag>> {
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
            for s in 0..l.slots.len() {
                let base = l.slots[s].class;
                if vtable.contains_key(&(s, c)) || !l.c.is_subtype(ty, base) {
                    continue;
                }
                if let Some(f) = l.implementation(s, ty) {
                    vtable.insert((s, c), f);
                }
            }
            for (syn, t, _) in l.class_texts.clone() {
                if l.c.is_subtype(ty, t) {
                    if let Some(i) = l.op_inst(text_op(syn), ty) {
                        l.func(i);
                    }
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
    for (syn, t, f) in std::mem::take(&mut l.class_texts) {
        let body = class_text(&mut l, syn, t, f);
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
    direct_calls(&mut p, &defaults);
    exit_handlers(&mut p);
    raising(&mut p);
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
        }
    }
    p.uncaught = uncaught.filter(|_| host_sees_errors(&p));
    prune(&mut p);
    if unused_globals(&mut p) {
        let empty: Vec<bool> = p.funcs.iter().map(|f| f.body.is_empty()).collect();
        let calls_nothing = |s: &Stmt| matches!(&s.kind, StmtKind::Expr(Expr { kind: ExprKind::Call(f, _), .. }) if empty[f.0 as usize]);
        let start = &mut p.funcs[p.main.0 as usize].body;
        match &mut start[..] {
            [Stmt { kind: StmtKind::Try { body, .. }, .. }] => body.retain(|s| !calls_nothing(s)),
            _ => start.retain(|s| !calls_nothing(s)),
        }
        prune(&mut p);
    }
    local_globals(&mut p);
    for g in &mut p.globals {
        g.needs_check = !matches!(
            p.types.get(g.ty),
            Type::Int(_) | Type::Float(_) | Type::Bool | Type::Str | Type::List(_) | Type::Dict(..) | Type::Set(_) | Type::Optional(_)
        );
    }
    checked_globals(&mut p);
    raising(&mut p);
    mutations(&mut p);
    symbols(&mut p);
    let problems = quiet_functions(&p);
    if problems.is_empty() { Ok(p) } else { Err(problems) }
}

/// Errors can leave functions that the program gives to the host: callbacks and exports.
fn host_sees_errors(p: &Program) -> bool {
    let takes_function = |x: &Extern| x.params.iter().any(|t| matches!(p.types.get(*t), Type::Func { .. }));
    p.any_closure_raises && p.externs.iter().any(takes_function) || p.funcs.iter().any(|f| f.raises && f.export.is_some())
}

fn text_op(s: Syn) -> Op {
    if s == Syn::Str { Op::Str } else { Op::Repr }
}

/// `str(x)` of an object: the most derived class with an own text method decides.
fn class_text(l: &mut Lower, syn: Syn, t: Ty, f: FuncId) -> Block {
    let op = text_op(syn);
    let ty = l.ty(t);
    let span = l.funcs[f.0 as usize].span;
    let a = ex(ExprKind::Local(LocalId(0)), ty, span);
    let mut found: Vec<(usize, ClassId, crate::tir::InstId)> = vec![];
    for c in l.made.clone() {
        let sub = l.class_ty[c.0 as usize];
        if !l.c.is_subtype(sub, t) || l.c.unused_class(sub) {
            continue;
        }
        if let Some(i) = l.op_inst(op, sub) {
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
fn direct_calls(p: &mut Program, defaults: &[FuncId]) {
    struct Direct<'a> {
        p: &'a Program,
        defaults: &'a [FuncId],
    }
    impl Visit for Direct<'_> {
        fn expr(&mut self, e: &mut Expr) {
            walk_expr(self, e);
            let ExprKind::CallVirtual(slot, args) = &mut e.kind else { return };
            let Type::Class(class) = *self.p.types.get(args[0].ty) else { return };
            let mut found: Option<FuncId> = None;
            for (i, c) in self.p.classes.iter().enumerate() {
                let Some(f) = c.vtable[slot.0 as usize] else { continue };
                if !is_subclass(self.p, ClassId(i as u32), class) {
                    continue;
                }
                if found.is_some_and(|g| g != f) {
                    return;
                }
                found = Some(f);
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
    let mut bodies: Vec<Block> = p.funcs.iter_mut().map(|f| std::mem::take(&mut f.body)).collect();
    let mut v = Direct { p, defaults };
    bodies.iter_mut().for_each(|b| v.block(b));
    for (f, b) in p.funcs.iter_mut().zip(bodies) {
        f.body = b;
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
fn raising(p: &mut Program) {
    let e = Errors::new(p);
    let (funcs, slots, closures) = (e.funcs, e.slots, e.closures);
    p.funcs.iter_mut().zip(funcs).for_each(|(f, s)| f.raises = s != 0);
    p.slots.iter_mut().zip(slots).for_each(|(x, s)| x.raises = s != 0);
    p.any_closure_raises = closures != 0;
}

/// The checker puts `except SystemExit: raise` before every `except Exception`, and the same for
/// `KeyboardInterrupt`. Removes it where no such error can leave the body of the `try`.
fn exit_handlers(p: &mut Program) {
    crate::scan::EXITS.iter().for_each(|name| exit_handler(p, name));
}

fn exit_handler(p: &mut Program, name: &str) {
    let Some(exit) = p.classes.iter().position(|c| c.name == name) else { return };
    let exit = ClassId(exit as u32);
    let again = |c: &Catch| matches!(&c.body[..], [Stmt { kind: StmtKind::Raise(e), .. }] if matches!(e.kind, ExprKind::Local(v) if Some(v) == c.var));
    let mut found: Vec<(&Stmt, &Block, usize)> = vec![];
    for f in &p.funcs {
        each_stmt(Node::Block(&f.body), &mut |s| {
            if let StmtKind::Try { body, catches, .. } = &s.kind {
                let at = catches.iter().position(|c| c.class == exit && again(c)).filter(|_| catches.len() > 1);
                found.extend(at.map(|at| (s, body, at)));
            }
        });
    }
    if found.is_empty() {
        return;
    }
    let e = Errors::new(p);
    found.retain(|(_, body, _)| e.block(body) & e.raised(exit) == 0);
    let useless: HashMap<*const Stmt, usize> = found.into_iter().map(|(s, _, at)| (s as *const Stmt, at)).collect();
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
    p.funcs.iter_mut().for_each(|f| d.block(&mut f.body));
}

/// The runtime calls these where nobody could catch an error.
fn quiet_functions(p: &Program) -> Vec<Diag> {
    let mut out: Vec<Diag> = vec![];
    if p.key_ops.is_empty() && p.classes.iter().all(|c| c.del.is_none()) {
        return out;
    }
    let errors = Errors::new(p);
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

// --------------------------------------------------------------- reachability

struct Reach<'a> {
    p: &'a Program,
    funcs: Vec<bool>,
    slots: Vec<bool>,
    externs: Vec<bool>,
    globals: Vec<bool>,
    made: Vec<bool>,
    todo: Vec<FuncId>,
}

impl Reach<'_> {
    fn func(&mut self, f: FuncId) {
        if !std::mem::replace(&mut self.funcs[f.0 as usize], true) {
            self.todo.push(f);
        }
    }
    fn slot(&mut self, s: SlotId) {
        if std::mem::replace(&mut self.slots[s.0 as usize], true) {
            return;
        }
        for (i, c) in self.p.classes.iter().enumerate() {
            if let (true, Some(f)) = (self.made[i], c.vtable[s.0 as usize]) {
                self.func(f);
            }
        }
    }
    fn class(&mut self, c: ClassId) {
        if std::mem::replace(&mut self.made[c.0 as usize], true) {
            return;
        }
        let class = &self.p.classes[c.0 as usize];
        class.del.into_iter().for_each(|f| self.func(f));
        for (s, f) in class.vtable.iter().enumerate() {
            if let (true, Some(f)) = (self.slots[s], f) {
                self.func(*f);
            }
        }
    }
}

impl Visit for Reach<'_> {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        match &e.kind {
            ExprKind::Call(f, _) | ExprKind::FuncRef(f) | ExprKind::Closure { func: f, .. } => self.func(*f),
            ExprKind::CallVirtual(s, _) => self.slot(*s),
            ExprKind::CallExtern(x, _) => self.externs[x.0 as usize] = true,
            ExprKind::Global(g) => self.globals[g.0 as usize] = true,
            ExprKind::New(c) => self.class(*c),
            _ => {}
        }
    }
}

struct Renumber {
    funcs: Vec<u32>,
    slots: Vec<u32>,
    externs: Vec<u32>,
    globals: Vec<u32>,
}

impl Visit for Renumber {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        match &mut e.kind {
            ExprKind::Call(f, _) | ExprKind::FuncRef(f) | ExprKind::Closure { func: f, .. } => f.0 = self.funcs[f.0 as usize],
            ExprKind::CallVirtual(s, _) => s.0 = self.slots[s.0 as usize],
            ExprKind::CallExtern(x, _) => x.0 = self.externs[x.0 as usize],
            ExprKind::Global(g) => g.0 = self.globals[g.0 as usize],
            _ => {}
        }
    }
}

fn numbers(keep: &[bool]) -> Vec<u32> {
    let mut n = 0;
    keep.iter()
        .map(|k| {
            n += u32::from(*k);
            n.wrapping_sub(1)
        })
        .collect()
}

fn filter<T>(v: &mut Vec<T>, keep: &[bool]) {
    let mut it = keep.iter();
    v.retain(|_| it.next().copied().unwrap_or(false));
}

/// Removes what the program never uses.
pub fn prune(p: &mut Program) {
    let mut bodies: Vec<Block> = p.funcs.iter_mut().map(|f| std::mem::take(&mut f.body)).collect();
    let mut r = Reach {
        p,
        funcs: vec![false; p.funcs.len()],
        slots: vec![false; p.slots.len()],
        externs: vec![false; p.externs.len()],
        globals: vec![false; p.globals.len()],
        made: vec![false; p.classes.len()],
        todo: vec![],
    };
    r.func(p.main);
    p.uncaught.into_iter().for_each(|f| r.func(f));
    for (i, f) in p.funcs.iter().enumerate() {
        if f.export.is_some() {
            r.func(FuncId(i as u32));
        }
    }
    for k in p.key_ops.values() {
        r.func(k.hash);
        r.func(k.eq);
    }
    while let Some(f) = r.todo.pop() {
        r.block(&mut bodies[f.0 as usize]);
    }
    let Reach { funcs, slots, externs, globals, made, .. } = r;
    let mut n = Renumber { funcs: numbers(&funcs), slots: numbers(&slots), externs: numbers(&externs), globals: numbers(&globals) };
    for (f, mut b) in p.funcs.iter_mut().zip(bodies) {
        n.block(&mut b);
        f.body = b;
    }
    filter(&mut p.funcs, &funcs);
    filter(&mut p.slots, &slots);
    filter(&mut p.externs, &externs);
    filter(&mut p.globals, &globals);
    p.main.0 = n.funcs[p.main.0 as usize];
    p.uncaught = p.uncaught.map(|f| FuncId(n.funcs[f.0 as usize]));
    for k in p.key_ops.values_mut() {
        k.hash.0 = n.funcs[k.hash.0 as usize];
        k.eq.0 = n.funcs[k.eq.0 as usize];
    }
    for (c, made) in p.classes.iter_mut().zip(made) {
        filter(&mut c.vtable, &slots);
        for f in c.vtable.iter_mut().chain([&mut c.del]) {
            *f = f.filter(|_| made).map(|f| FuncId(n.funcs[f.0 as usize]));
        }
    }
}

// -------------------------------------------------------------------- globals

/// Global variables a block uses.
struct Globals(HashSet<GlobalId>);

impl Visit for Globals {
    fn expr(&mut self, e: &mut Expr) {
        if let ExprKind::Global(g) = e.kind {
            self.0.insert(g);
        }
        walk_expr(self, e);
    }
}

struct Rename<'a>(&'a HashMap<GlobalId, LocalId>, &'a [u32]);

impl Visit for Rename<'_> {
    fn expr(&mut self, e: &mut Expr) {
        if let ExprKind::Global(g) = &mut e.kind {
            match self.0.get(g) {
                Some(l) => e.kind = ExprKind::Local(*l),
                None => g.0 = self.1[g.0 as usize],
            }
        }
        walk_expr(self, e);
    }
}

/// Removes top-level variables that are filled in but never read, such as the tables of library
/// modules. True when something was removed.
fn unused_globals(p: &mut Program) -> bool {
    struct Count(Vec<u32>);
    impl Visit for Count {
        fn expr(&mut self, e: &mut Expr) {
            if let ExprKind::Global(g) = e.kind {
                self.0[g.0 as usize] += 1;
            }
            walk_expr(self, e);
        }
    }
    let mut any = false;
    loop {
        let mut n = Count(vec![0; p.globals.len()]);
        p.funcs.iter_mut().for_each(|f| n.block(&mut f.body));
        let types = &p.types;
        let mut changed = false;
        for f in &mut p.funcs {
            f.body.retain(|s| {
                let StmtKind::Assign(Expr { kind: ExprKind::Global(g), .. }, v) = &s.kind else { return true };
                let keep = n.0[g.0 as usize] > 1 || !is_harmless(types, v);
                changed |= !keep;
                keep
            });
        }
        if !changed {
            return any;
        }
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
fn local_globals(p: &mut Program) {
    let mut users: Vec<Vec<usize>> = vec![vec![]; p.globals.len()];
    for (i, f) in p.funcs.iter_mut().enumerate() {
        let mut g = Globals(HashSet::default());
        g.block(&mut f.body);
        g.0.iter().for_each(|g| users[g.0 as usize].push(i));
    }
    // Functions `main` calls without arguments: the top-level code of the modules.
    let once: HashSet<usize> = module_starts(p).into_iter().map(|f| f.0 as usize).collect();
    let mut called: HashMap<FuncId, u32> = HashMap::default();
    struct Count<'a>(&'a mut HashMap<FuncId, u32>);
    impl Visit for Count<'_> {
        fn expr(&mut self, e: &mut Expr) {
            if let ExprKind::Call(f, _) = &e.kind {
                *self.0.entry(*f).or_default() += 1;
            }
            walk_expr(self, e);
        }
    }
    p.funcs.iter_mut().for_each(|f| Count(&mut called).block(&mut f.body));

    let keep: Vec<bool> = users
        .iter()
        .map(|u| !matches!(u[..], [f] if once.contains(&f) && called.get(&FuncId(f as u32)) == Some(&1) && !p.funcs[f].is_closure))
        .collect();
    let new = numbers(&keep);
    for i in 0..p.funcs.len() {
        let mine: Vec<usize> = (0..keep.len()).filter(|g| !keep[*g] && users[*g] == [i]).collect();
        let mut map: HashMap<GlobalId, LocalId> = HashMap::default();
        let mut body = std::mem::take(&mut p.funcs[i].body);
        for g in mine {
            let id = GlobalId(g as u32);
            let info = &p.globals[g];
            let f = &mut p.funcs[i];
            let l = LocalId(f.locals.len() as u32);
            f.locals.push(Local { name: info.name.clone(), ty: info.ty, boxed: false, mutated: false, hidden: false });
            map.insert(id, l);
            let uses = |s: &mut Stmt| {
                let mut u = Globals(HashSet::default());
                u.stmt(s);
                u.0.contains(&id)
            };
            let Some(at) = body.iter_mut().position(uses) else { continue };
            let span = body[at].span;
            let mut first = None;
            if let StmtKind::Assign(Expr { kind: ExprKind::Global(h), .. }, v) = &mut body[at].kind {
                let mut u = Globals(HashSet::default());
                u.expr(v);
                if *h == id && !u.0.contains(&id) {
                    first = Some(std::mem::replace(v, text("", span)));
                }
            }
            match first {
                Some(v) => body[at].kind = StmtKind::Let(l, Some(v)),
                None => {
                    let zero = natural(&p.types, info.ty, span);
                    body.insert(at, st(StmtKind::Let(l, zero), span));
                }
            }
        }
        Rename(&map, &new).block(&mut body);
        p.funcs[i].body = body;
    }
    filter(&mut p.globals, &keep);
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
fn checked_globals(p: &mut Program) {
    if !p.globals.iter().any(|g| g.needs_check) {
        return;
    }
    struct Refs {
        funcs: HashSet<FuncId>,
        slots: HashSet<SlotId>,
        closures: bool,
        /// Objects may be released, which runs `__del__`.
        globals: HashSet<GlobalId>,
    }
    impl Visit for Refs {
        fn expr(&mut self, e: &mut Expr) {
            walk_expr(self, e);
            match &e.kind {
                ExprKind::Call(f, _) => {
                    self.funcs.insert(*f);
                }
                ExprKind::CallVirtual(s, _) => {
                    self.slots.insert(*s);
                }
                ExprKind::CallClosure(..) | ExprKind::CallExtern(..) => self.closures = true,
                ExprKind::Global(g) => {
                    self.globals.insert(*g);
                }
                _ => {}
            }
        }
    }
    let collect = |b: &mut dyn FnMut(&mut Refs)| {
        let mut r = Refs { funcs: HashSet::default(), slots: HashSet::default(), closures: false, globals: HashSet::default() };
        b(&mut r);
        r
    };
    let mut refs = vec![];
    let mut values = function_values(p);
    for f in &mut p.funcs {
        refs.push(collect(&mut |r| r.block(&mut f.body)));
    }
    values.extend(p.funcs.iter().enumerate().filter(|(_, f)| f.export.is_some()).map(|(i, _)| FuncId(i as u32)));
    // Functions the runtime may call at any time.
    let hidden: Vec<FuncId> = p.classes.iter().filter_map(|c| c.del).chain(p.key_ops.values().flat_map(|k| [k.hash, k.eq])).collect();
    let mut reached: HashSet<FuncId> = HashSet::default();
    let mut early: HashSet<GlobalId> = HashSet::default();
    let mut safe: HashSet<GlobalId> = HashSet::default();
    let mut reach = |start: Refs, early: &mut HashSet<GlobalId>| {
        let mut todo: Vec<FuncId> = vec![];
        let add = |r: &Refs, todo: &mut Vec<FuncId>, early: &mut HashSet<GlobalId>| {
            early.extend(&r.globals);
            todo.extend(&r.funcs);
            if r.closures {
                todo.extend(&values);
            }
            for s in &r.slots {
                todo.extend(p.classes.iter().filter_map(|c| c.vtable[s.0 as usize]));
            }
        };
        todo.extend(&hidden);
        add(&start, &mut todo, early);
        while let Some(f) = todo.pop() {
            if reached.insert(f) {
                add(&refs[f.0 as usize], &mut todo, early);
            }
        }
    };
    for f in module_starts(p) {
        let mut top = p.funcs[f.0 as usize].body.clone();
        for s in &mut top {
            if let StmtKind::Assign(Expr { kind: ExprKind::Global(g), .. }, v) = &mut s.kind {
                let g = *g;
                reach(collect(&mut |r| r.expr(v)), &mut early);
                if !early.contains(&g) {
                    safe.insert(g);
                }
                continue;
            }
            // A `return` or an error at the top level ends the whole program.
            let mut r = collect(&mut |r| r.stmt(s));
            r.globals.retain(|g| !safe.contains(g));
            reach(r, &mut early);
        }
    }
    for g in safe {
        p.globals[g.0 as usize].needs_check = false;
    }
}

// ------------------------------------------------------------------ variables

struct Mutated<'a> {
    types: &'a TypeTable,
    inout: &'a [bool],
    locals: HashSet<LocalId>,
}

impl Mutated<'_> {
    fn root(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Local(l) => {
                self.locals.insert(*l);
            }
            ExprKind::Field(o, _) if matches!(self.types.get(o.ty), Type::Struct(_)) => self.root(o),
            _ => {}
        }
    }
}

impl Visit for Mutated<'_> {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        if let ExprKind::Call(f, args) = &e.kind {
            if self.inout[f.0 as usize] {
                self.root(&args[0]);
            }
        }
    }
    fn stmt(&mut self, s: &mut Stmt) {
        walk_stmt(self, s);
        if let StmtKind::Assign(p, _) | StmtKind::OpAssign(p, ..) | StmtKind::StrAppend(p, _) = &s.kind {
            self.root(p);
        }
    }
}

fn mutations(p: &mut Program) {
    let inout: Vec<bool> = p.funcs.iter().map(|f| f.self_inout).collect();
    for f in &mut p.funcs {
        let mut m = Mutated { types: &p.types, inout: &inout, locals: HashSet::default() };
        m.block(&mut f.body);
        for l in m.locals {
            f.locals[l.0 as usize].mutated = true;
        }
    }
}

// ---------------------------------------------------------------------- names

/// Readable identifiers that are valid and unique in C and JavaScript.
fn symbols(p: &mut Program) {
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
    p.globals.iter_mut().for_each(|c| c.symbol = name(&c.name));
    p.funcs.iter_mut().for_each(|c| c.symbol = name(&c.name));
}
