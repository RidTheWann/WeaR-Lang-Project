//! Statements and the state of one function being translated.

use crate::analysis::{children, walk_block, FuncFacts, Root};
use crate::js::{prec, Js, Kind, Range, ANY_INT, INT32};
use crate::Cx;
use std::collections::HashMap;
use wear_ir::*;
use wear_syntax::source::Span;

/// What happens to a struct value, which decides whether it must be copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dest {
    /// Becomes the value of a local.
    Local(LocalId),
    /// Stored in an object, list, dict, enum or global.
    Store,
    /// Becomes a part of a struct or tuple, which may end up anywhere.
    Part,
    Return,
}

struct Loop {
    /// Set when `continue` has to run statements after the body: label of the body block.
    label: Option<String>,
}

pub struct Fx<'c, 'a> {
    pub cx: &'c mut Cx<'a>,
    pub f: &'a Func,
    pub id: FuncId,
    pub facts: std::rc::Rc<FuncFacts>,
    pub locals: Vec<Option<String>>,
    pub ranges: Vec<Range>,
    /// The local holds its own object: it may be handed over instead of copied.
    owned: Vec<bool>,
    /// Another local may refer to the same object.
    aliased: Vec<bool>,
    pub out: String,
    pub indent: usize,
    loops: Vec<Loop>,
    /// Inside a part that is evaluated conditionally or repeatedly: statements cannot be moved out.
    pub lazy: bool,
    finally: usize,
    flags: HashMap<*const Expr, (bool, bool)>,
    /// Name for recursion in closures, and whether it was needed.
    pub self_name: Option<(String, bool)>,
}

impl<'c, 'a> Fx<'c, 'a> {
    pub fn new(cx: &'c mut Cx<'a>, id: FuncId, indent: usize) -> Self {
        let f = &cx.p.funcs[id.0 as usize];
        let n = f.locals.len();
        let facts = cx.func_facts[id.0 as usize].clone();
        let ranges = f.locals.iter().map(|l| cx.type_range(l.ty)).collect();
        let mut fx = Fx {
            cx,
            f,
            id,
            locals: vec![None; n],
            ranges,
            owned: vec![true; n],
            aliased: vec![false; n],
            facts,
            out: String::new(),
            indent,
            loops: vec![],
            lazy: false,
            finally: 0,
            flags: HashMap::new(),
            self_name: None,
        };
        fx.find_aliases();
        for l in &f.captures {
            fx.ranges[l.0 as usize] = fx.known_range(*l, fx.ranges[l.0 as usize]);
        }
        fx
    }

    // ------------------------------------------------------------ helpers

    pub fn line(&mut self, text: &str) {
        for _ in 0..self.indent {
            self.out.push_str("  ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    pub fn ty(&self, id: TypeId) -> &'a Type {
        self.cx.p.types.get(id)
    }

    pub fn at(&mut self, span: Span) -> String {
        self.cx.at(span)
    }

    fn local_name(&self, l: LocalId) -> &'a str {
        &self.f.locals[l.0 as usize].name
    }

    pub fn declare(&mut self, l: LocalId) -> String {
        let name = self.cx.names.local(self.local_name(l));
        self.locals[l.0 as usize] = Some(name.clone());
        name
    }

    /// Whether assignments to the local modify the caller's struct.
    pub fn is_inout_self(&self, l: LocalId) -> bool {
        self.f.self_inout && self.f.params.first() == Some(&l)
    }

    /// Evaluates now and keeps the value: `const $1 = ...;`.
    pub fn keep(&mut self, js: Js) -> Js {
        if js.kind == Kind::Const {
            return js;
        }
        let name = self.cx.names.temp();
        self.line(&format!("const {name} = {};", js.arg()));
        Js { range: js.range, ..Js::atom(name, Kind::Const) }
    }

    /// Declares a variable with a first value.
    pub fn variable(&mut self, value: &str) -> String {
        let name = self.cx.names.temp();
        self.line(&format!("let {name} = {value};"));
        name
    }

    /// Declares a variable that is assigned within an expression.
    pub fn slot(&mut self) -> String {
        let name = self.cx.names.temp();
        self.line(&format!("let {name};"));
        name
    }

    // ------------------------------------------------- statements in expressions

    /// (moves statements in front when evaluated here, cannot be written as an expression)
    pub fn flags(&mut self, e: &Expr) -> (bool, bool) {
        let key = e as *const Expr;
        if let Some(&f) = self.flags.get(&key) {
            return f;
        }
        let f = match &e.kind {
            ExprKind::Block(stmts, v) => {
                let (soft, hard) = self.flags(v);
                if stmts.is_empty() {
                    (soft, hard)
                } else if let Some((a, b)) = self.coalesce(stmts, v) {
                    let (a, b) = (self.flags(a), self.flags(b));
                    (a.0 || b.1, a.1 || b.1)
                } else {
                    (true, hard || !stmts.iter().all(|s| self.fits_in_expr(s)))
                }
            }
            ExprKind::And(a, b) | ExprKind::Or(a, b) => {
                let (a, b) = (self.flags(a), self.flags(b));
                (a.0 || b.1, a.1 || b.1)
            }
            ExprKind::Cond(c, a, b) => {
                let (c, a, b) = (self.flags(c), self.flags(a), self.flags(b));
                (c.0 || a.1 || b.1, c.1 || a.1 || b.1)
            }
            _ => {
                let mut all = (false, false);
                children(e, &mut |c| {
                    let f = self.flags(c);
                    all = (all.0 || f.0, all.1 || f.1);
                });
                let moves = self.receiver_may_move(e);
                (all.0 || moves, all.1 || moves)
            }
        };
        self.flags.insert(key, f);
        f
    }

    pub fn is_hard(&mut self, e: &Expr) -> bool {
        self.flags(e).1
    }

    /// Whether translating `e` right here emits statements.
    pub fn hoists(&mut self, e: &Expr) -> bool {
        !self.lazy && self.flags(e).0
    }

    fn fits_in_expr(&mut self, s: &Stmt) -> bool {
        match &s.kind {
            // A captured variable needs a real declaration, which gives every evaluation its own.
            StmtKind::Let(l, v) => {
                !self.facts.captured[l.0 as usize] && v.as_ref().map_or(true, |v| !self.is_hard(v))
            }
            StmtKind::Expr(e) => !self.is_hard(e),
            StmtKind::Assign(place, v) => {
                let simple = match &place.kind {
                    ExprKind::Local(_) | ExprKind::Global(_) => true,
                    ExprKind::Field(base, _) => !self.may_move(base, [v]),
                    _ => false,
                };
                simple
                    && !self.is_hard(place)
                    && !self.is_hard(v)
            }
            StmtKind::OpAssign(place, _, v) | StmtKind::StrAppend(place, v) => {
                matches!(place.kind, ExprKind::Local(_) | ExprKind::Global(_)) && !self.is_hard(v)
            }
            StmtKind::Block(b) => b.iter().all(|s| self.fits_in_expr(s)),
            _ => false,
        }
    }

    /// First value of a variable.
    fn initial(&mut self, l: LocalId, e: &Expr) -> Js {
        if let (true, ExprKind::Builtin(Builtin::ListRepeat, args)) = (self.facts.bytes[l.0 as usize], &e.kind) {
            if let ExprKind::ListLit(items) = &args[0].kind {
                let args = self.seq(&[&items[0], &args[1]]);
                let kind = args[0].kind.max(args[1].kind).max(Kind::Panics);
                let make = self.cx.rt("$bytes");
                return Js::call(format!("{make}({}, {})", args[0].arg(), args[1].arg()), kind);
            }
        }
        self.own(e, Dest::Local(l))
    }

    /// The statement as an expression; only for statements that `fits_in_expr` accepts.
    pub fn stmt_as_expr(&mut self, s: &Stmt, parts: &mut Vec<String>) {
        match &s.kind {
            StmtKind::Let(l, None) => {
                let name = self.declare(*l);
                self.line(&format!("let {name};"));
            }
            StmtKind::Let(l, Some(e)) => {
                let v = self.initial(*l, e);
                let name = self.declare(*l);
                self.line(&format!("let {name};"));
                self.set_range(*l, v.range);
                parts.push(format!("{name} = {}", v.arg()));
            }
            StmtKind::Expr(e) => {
                let v = self.expr(e);
                if v.kind > Kind::Const {
                    parts.push(v.arg());
                }
            }
            StmtKind::Assign(place, v) => {
                let text = self.assign(place, v, s.span, false);
                parts.push(text);
            }
            StmtKind::OpAssign(place, op, v) => {
                let text = self.op_assign(place, *op, v, s.span, false);
                parts.push(text);
            }
            StmtKind::StrAppend(place, v) => {
                let text = self.str_append(place, v);
                parts.push(text);
            }
            StmtKind::Block(b) => b.iter().for_each(|s| self.stmt_as_expr(s, parts)),
            // `fits_in_expr` sends everything else to `Fx::stmt`.
            _ => debug_assert!(false, "statement inside an expression"),
        }
    }

    // -------------------------------------------------------- struct copies

    /// The function modifies this parameter in place, which the caller must not notice, or shares it
    /// with a closure, which must not notice what the caller does later.
    fn copied_at_entry(&self, l: LocalId) -> bool {
        let i = l.0 as usize;
        self.cx.facts.is_mutable(self.f.locals[i].ty)
            && !self.is_inout_self(l)
            && (self.facts.in_place[i] || self.facts.captured[i] || self.f.locals[i].boxed)
    }

    /// Finds locals that will share an object with something else. Must agree with `must_copy`.
    fn find_aliases(&mut self) {
        if self.cx.facts.changed.is_empty() {
            return;
        }
        for l in &self.f.params {
            // Parameters that are modified are copied at the start.
            let i = l.0 as usize;
            self.owned[i] = self.copied_at_entry(*l);
        }
        let mut found: Vec<(LocalId, &Expr)> = vec![];
        walk_block(
            &self.f.body,
            &mut |s| match &s.kind {
                StmtKind::Let(l, Some(e)) => found.push((*l, e)),
                StmtKind::Assign(place, e) => {
                    if let ExprKind::Local(l) = place.kind {
                        found.push((l, e));
                    }
                }
                _ => {}
            },
            &mut |_| {},
        );
        while let Some((l, e)) = found.pop() {
            if !self.cx.facts.is_mutable(e.ty) {
                continue;
            }
            match &e.kind {
                ExprKind::Cond(_, a, b) => {
                    found.push((l, a));
                    found.push((l, b));
                }
                ExprKind::Block(_, v) | ExprKind::Some(v) => found.push((l, v)),
                _ => {
                    let root = self.cx.facts.root(self.cx.p, self.id, e);
                    if root != Root::Fresh && !self.must_copy(e, Dest::Local(l)) {
                        self.owned[l.0 as usize] = false;
                        if let Root::Local(r) = root {
                            self.aliased[r.0 as usize] = true;
                        }
                    }
                }
            }
        }
    }

    /// The object of local `r` is not used by anybody after `e` was read.
    fn is_move(&self, e: &Expr, r: LocalId) -> bool {
        let i = r.0 as usize;
        // Tuples are only tracked when some struct inside a tuple is modified in place.
        if !self.cx.facts.is_mutable(self.f.locals[i].ty) {
            return false;
        }
        if !self.owned[i] || self.aliased[i] || self.facts.captured[i] || self.is_inout_self(r) || self.finally > 0 {
            return false;
        }
        let mut e = e;
        loop {
            e = match &e.kind {
                ExprKind::Local(_) => return self.facts.last_reads.contains(&(e as *const Expr)),
                ExprKind::Field(a, _) | ExprKind::TupleField(a, _) => a,
                ExprKind::Unwrap { expr, .. } => expr,
                _ => return false,
            }
        }
    }

    fn must_copy(&self, e: &Expr, dest: Dest) -> bool {
        let facts = &self.cx.facts;
        let root = facts.root(self.cx.p, self.id, e);
        let shared = facts.touches(e.ty, &facts.shared_changes);
        match (root, dest) {
            (Root::Fresh, _) => false,
            (Root::Local(r), _) if self.is_move(e, r) => false,
            (Root::Local(r), Dest::Local(d)) => {
                // The caller's variable may also be reachable in other ways.
                let elsewhere = self.is_inout_self(r) && facts.touches(e.ty, &self.facts.effects);
                let (r, d) = (r.0 as usize, d.0 as usize);
                self.facts.in_place[r] || self.facts.in_place[d] || self.facts.captured[d] || elsewhere
            }
            (Root::Shared, Dest::Local(d)) => {
                let d = d.0 as usize;
                self.facts.in_place[d]
                    || (self.facts.captured[d] && shared)
                    || facts.touches(e.ty, &self.facts.effects)
                    || facts.touches(e.ty, &self.facts.self_effects)
            }
            (Root::Shared, Dest::Store) => shared,
            // Objects in shared places must not belong to a local that may modify them or return them
            // to somebody who does.
            (Root::Local(_), Dest::Store | Dest::Part) | (Root::Shared, Dest::Part) => true,
            (Root::Shared, Dest::Return) => true,
            (Root::Local(r), Dest::Return) => {
                !self.owned[r.0 as usize] || (self.finally > 0 && self.facts.in_place[r.0 as usize])
            }
        }
    }

    /// Translates a value for a new owner, copying structs where sharing could be noticed.
    pub fn own(&mut self, e: &Expr, dest: Dest) -> Js {
        if !self.cx.facts.is_mutable(e.ty) {
            return self.expr(e);
        }
        match &e.kind {
            ExprKind::Cond(c, a, b) => self.cond(c, a, b, &mut |fx, e| fx.own(e, dest)),
            ExprKind::Block(stmts, v) => self.block_expr(stmts, v, &mut |fx, e| fx.own(e, dest)),
            ExprKind::Some(v) => self.own(v, dest),
            _ => {
                let copy = self.must_copy(e, dest);
                let js = self.expr(e);
                if copy {
                    self.cx.copy(js, e.ty)
                } else {
                    js
                }
            }
        }
    }

    /// Arguments of a call to `callee`; the callee borrows them.
    pub fn args(&mut self, call: &Expr, callee: Option<FuncId>, args: &[Expr]) -> Vec<Js> {
        let mutable = !self.cx.facts.changed.is_empty() && args.iter().any(|a| self.cx.facts.is_mutable(a.ty));
        if !mutable {
            return self.seq(&args.iter().collect::<Vec<_>>());
        }
        let effects = self.cx.facts.call_effects(self.cx.p, call).unwrap_or_default();
        let inout = callee.is_some_and(|f| self.cx.p.funcs[f.0 as usize].self_inout);
        let receiver = if inout { args.first().map(|a| self.cx.facts.root(self.cx.p, self.id, a)) } else { None };
        if let (false, [first, rest @ ..]) = (self.lazy, args) {
            if self.receiver_may_move(call) {
                let place = self.steady(first);
                let mut done = vec![place];
                for a in rest {
                    let js = self.expr(a);
                    let js = if self.cx.facts.is_mutable(a.ty) && self.cx.facts.root(self.cx.p, self.id, a) != Root::Fresh {
                        self.cx.copy(js, a.ty)
                    } else {
                        js
                    };
                    done.push(self.keep(js));
                }
                return done;
            }
        }
        let mut copies = vec![];
        for (i, a) in args.iter().enumerate() {
            let copy = self.cx.facts.is_mutable(a.ty)
                && !(inout && i == 0)
                && match self.cx.facts.root(self.cx.p, self.id, a) {
                    Root::Fresh => false,
                    root => {
                        let later = args[i + 1..].iter().any(|b| self.may_modify(b, a.ty));
                        later
                            || (root == Root::Shared && self.cx.facts.touches(a.ty, &effects))
                            || (receiver == Some(root) && self.cx.facts.touches(a.ty, &effects))
                    }
                };
            copies.push(copy);
        }
        let mut done: Vec<Js> = vec![];
        for (a, copy) in args.iter().zip(copies) {
            self.before(a, &mut done);
            let js = self.expr(a);
            done.push(if copy { self.cx.copy(js, a.ty) } else { js });
        }
        done
    }

    /// Whether evaluating `e` may modify a struct of type `ty` in place.
    fn may_modify(&mut self, e: &Expr, ty: TypeId) -> bool {
        let found = std::cell::Cell::new(false);
        let facts = &self.cx.facts;
        crate::analysis::walk_expr(
            e,
            &mut |s| {
                if matches!(s.kind, StmtKind::Assign(..) | StmtKind::OpAssign(..) | StmtKind::StrAppend(..)) {
                    found.set(true);
                }
            },
            &mut |e| {
                if let Some(effects) = facts.call_effects(self.cx.p, e) {
                    found.set(found.get() || facts.touches(ty, &effects));
                }
            },
        );
        found.get()
    }

    // ---------------------------------------------------- order of evaluation

    /// Call before translating `next`: when it emits statements, the operands that come before it
    /// have to be evaluated before those statements.
    pub fn before(&mut self, next: &Expr, done: &mut [Js]) {
        if self.hoists(next) {
            for js in done.iter_mut() {
                let taken = std::mem::replace(js, Js::int(0));
                *js = self.keep(taken);
            }
        }
    }

    /// Translates operands that are evaluated from left to right.
    pub fn seq(&mut self, list: &[&Expr]) -> Vec<Js> {
        let mut done = vec![];
        for e in list {
            self.before(e, &mut done);
            let js = self.expr(e);
            done.push(js);
        }
        done
    }

    pub fn set_range(&mut self, l: LocalId, init: Range) {
        let i = l.0 as usize;
        let ty = self.cx.type_range(self.f.locals[i].ty);
        let range = if !self.facts.assigned[i] {
            init
        } else if ty != ANY_INT {
            // Small types wrap around, so counting up does not mean getting larger. `u64` does not.
            if matches!(self.ty(self.f.locals[i].ty), Type::Int(IntKind::U64)) { (0, ANY_INT.1) } else { ty }
        } else {
            (
                if self.facts.grows[i] { init.0 } else { ANY_INT.0 },
                if self.facts.shrinks[i] { init.1 } else { ANY_INT.1 },
            )
        };
        self.ranges[i] = self.known_range(l, range);
    }

    /// `range` and what the analysis of the whole program found out.
    fn known_range(&self, l: LocalId, range: Range) -> Range {
        let known = self.cx.ranges.local(self.id, l, range);
        if known.0 <= known.1 { known } else { range }
    }

    // ----------------------------------------------------------- functions

    /// Declares the parameters. Call inside the scope of the function.
    pub fn params(&mut self) -> String {
        let names: Vec<String> = self.f.params.iter().map(|l| self.declare(*l)).collect();
        for l in &self.f.params {
            self.ranges[l.0 as usize] = self.known_range(*l, self.cx.type_range(self.f.locals[l.0 as usize].ty));
        }
        names.join(", ")
    }

    pub fn body(&mut self) {
        for l in &self.f.params {
            let i = l.0 as usize;
            let ty = self.f.locals[i].ty;
            if self.copied_at_entry(*l) {
                let name = self.locals[i].clone().unwrap_or_default();
                let copy = self.cx.copy(Js::atom(name.clone(), Kind::Read), ty);
                self.line(&format!("{name} = {};", copy.arg()));
            }
        }
        let f = self.f;
        self.stmts(&f.body);
        if f.ret != TypeTable::UNIT && !always_leaves(&f.body) {
            // Sema proved that the end is not reached. If that was wrong, do not go on with `undefined`.
            let at = self.at(f.span);
            let panic = self.cx.rt("$panic");
            self.line(&format!("{panic}(\"end of function reached\", {at});"));
        }
    }

    pub fn stmts(&mut self, b: &'_ [Stmt]) {
        for s in b {
            self.stmt(s);
        }
    }

    /// `{` was written by the caller, who also writes `}`.
    fn nested(&mut self, b: &[Stmt]) {
        self.nested_with(|fx| fx.stmts(b));
    }

    fn nested_with(&mut self, f: impl FnOnce(&mut Self)) {
        self.indent += 1;
        self.cx.names.open_scope();
        f(self);
        self.cx.names.close_scope();
        self.indent -= 1;
    }

    pub fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Let(l, None) => {
                let name = self.declare(*l);
                self.line(&format!("let {name};"));
            }
            StmtKind::Let(l, Some(e)) => {
                let e = self.enter_block(e);
                let v = self.initial(*l, e);
                let name = self.declare(*l);
                let word = if self.facts.assigned[l.0 as usize] { "let" } else { "const" };
                self.line(&format!("{word} {name} = {};", v.arg()));
                self.set_range(*l, v.range);
            }
            StmtKind::Assign(place, v) => {
                let text = self.assign(place, v, s.span, true);
                self.line(&format!("{text};"));
            }
            StmtKind::OpAssign(place, op, v) => {
                let text = self.op_assign(place, *op, v, s.span, true);
                self.line(&format!("{text};"));
            }
            StmtKind::StrAppend(place, v) => {
                let text = self.str_append(place, v);
                self.line(&format!("{text};"));
            }
            StmtKind::Expr(e) => self.discard(e),
            StmtKind::If(c, a, b) => self.if_stmt(c, a, b),
            StmtKind::Loop { cond, body, step } => self.loop_stmt(cond, body, step),
            StmtKind::ForRange { var, start, end, step, body } => self.for_range(*var, start, end, *step, body),
            StmtKind::Break => self.line("break;"),
            StmtKind::Continue => match self.loops.last().and_then(|l| l.label.clone()) {
                Some(label) => self.line(&format!("break {label};")),
                None => self.line("continue;"),
            },
            StmtKind::Return(None) => self.line("return;"),
            StmtKind::Return(Some(e)) => {
                let e = self.enter_block(e);
                let v = self.own(e, Dest::Return);
                self.line(&format!("return {};", v.arg()));
            }
            StmtKind::Raise(e) => {
                let v = self.expr(e);
                self.line(&format!("throw {};", v.arg()));
            }
            StmtKind::Try { body, catches, finally } => self.try_stmt(body, catches, finally.as_deref()),
            StmtKind::Print { parts, stderr } => {
                let text = self.concat(&parts.iter().collect::<Vec<_>>());
                let print = self.cx.rt(if *stderr { "$eprint" } else { "$print" });
                self.line(&format!("{print}({});", text.arg()));
            }
            StmtKind::Block(b) => {
                self.line("{");
                self.nested(b);
                self.line("}");
            }
        }
    }

    /// Emits the statements of a value that is itself evaluated right here, so that
    /// `x = { stmts; v }` needs no temporary.
    fn enter_block<'e>(&mut self, mut e: &'e Expr) -> &'e Expr {
        while let ExprKind::Block(stmts, v) = &e.kind {
            if self.coalesce(stmts, v).is_some() {
                break;
            }
            self.stmts(stmts);
            e = v;
        }
        e
    }

    fn discard(&mut self, e: &Expr) {
        let e = self.enter_block(e);
        match &e.kind {
            ExprKind::Cond(c, a, b) if self.is_hard(e) || e.ty == TypeTable::UNIT => {
                let c = self.expr(c);
                self.line(&format!("if ({}) {{", c.text));
                self.nested_with(|fx| fx.discard(a));
                self.line("} else {");
                self.nested_with(|fx| fx.discard(b));
                self.line("}");
            }
            _ => {
                let v = self.expr(e);
                if v.kind > Kind::Read {
                    // `function` and `{` at the start of a statement would be declarations and blocks.
                    let text = if v.text.starts_with("function") || v.text.starts_with('{') { format!("({})", v.text) } else { v.text };
                    self.line(&format!("{text};"));
                }
            }
        }
    }

    fn if_stmt(&mut self, c: &Expr, a: &[Stmt], b: &[Stmt]) {
        if let ExprKind::Bool(v) = c.kind {
            let taken = if v { a } else { b };
            if !taken.is_empty() {
                self.line("{");
                self.nested(taken);
                self.line("}");
            }
            return;
        }
        let cond = self.expr(c);
        // Known from the ranges of the variables.
        if let ("true" | "false", Kind::Const) = (cond.text.as_str(), cond.kind) {
            let taken = if cond.text == "true" { a } else { b };
            if !taken.is_empty() {
                self.line("{");
                self.nested(taken);
                self.line("}");
            }
            return;
        }
        self.if_with(cond, a, b, "");
    }

    /// `prefix` is `} else ` within a chain.
    fn if_with(&mut self, cond: Js, a: &[Stmt], b: &[Stmt], prefix: &str) {
        let (cond, a, b) = if a.is_empty() && !b.is_empty() { (cond.negated(), b, a) } else { (cond, a, b) };
        let before = self.out.len();
        self.line(&format!("{prefix}if ({}) {{", cond.text));
        let start = self.out.len();
        self.nested(a);
        if self.out.len() == start && prefix.is_empty() && b.is_empty() {
            // Nothing to do, for instance only a hint how large a list gets.
            self.out.truncate(before);
            if cond.kind > Kind::Pure {
                self.line(&format!("{};", cond.text));
            }
            return;
        }
        match b {
            [] => self.line("}"),
            [Stmt { kind: StmtKind::If(c, a2, b2), .. }] if !self.hoists(c) && !matches!(c.kind, ExprKind::Bool(_)) => {
                // Temporaries of the condition would land between `}` and `else`.
                let before = self.out.len();
                self.cx.names.open_scope();
                self.indent += 1;
                let cond = self.expr(c);
                self.indent -= 1;
                if self.out.len() == before {
                    self.if_with(cond, a2, b2, "} else ");
                } else {
                    let extra = self.out.split_off(before);
                    self.line("} else {");
                    self.out.push_str(&extra);
                    self.indent += 1;
                    self.if_with(cond, a2, b2, "");
                    self.indent -= 1;
                    self.line("}");
                }
                self.cx.names.close_scope();
            }
            _ => {
                self.line("} else {");
                self.nested(b);
                self.line("}");
            }
        }
    }

    // --------------------------------------------------------------- loops

    fn loop_stmt(&mut self, cond: &Expr, body: &[Stmt], step: &[Stmt]) {
        let hard = self.is_hard(cond);
        // `i < n` holds in the body until `i` is assigned.
        let bound = match &cond.kind {
            ExprKind::Binary(op @ (BinOp::Lt | BinOp::Le | BinOp::Ne | BinOp::Gt | BinOp::Ge), i, n) => match i.kind {
                ExprKind::Local(l) if !self.facts.captured[l.0 as usize] => Some((l, *op, n)),
                _ => None,
            },
            _ => None,
        };
        let step_fits = step.iter().all(|s| self.fits_in_expr(s));
        let infinite = matches!(cond.kind, ExprKind::Bool(true));
        let mut head = String::new();
        let mut bound_range = None;
        if !hard {
            // Evaluated many times: nothing can be moved in front of the loop.
            let lazy = std::mem::replace(&mut self.lazy, true);
            head = self.expr(cond).text;
            if let Some((l, op, n)) = bound {
                if matches!(self.ty(n.ty), Type::Int(IntKind::I64)) {
                    let n = self.quick_range(n);
                    let (lo, hi) = self.ranges[l.0 as usize];
                    bound_range = match op {
                        BinOp::Lt => Some((l, (lo, hi.min(n.1 - 1)))),
                        BinOp::Le => Some((l, (lo, hi.min(n.1)))),
                        BinOp::Gt => Some((l, (lo.max(n.0 + 1), hi))),
                        BinOp::Ge => Some((l, (lo.max(n.0), hi))),
                        _ => None,
                    };
                }
            }
            self.lazy = lazy;
        }
        let before = bound_range.map(|(l, r)| (l, std::mem::replace(&mut self.ranges[l.0 as usize], r)));
        // The bound only survives until the step if the body leaves the variable alone.
        let body_assigns = bound_range.is_some_and(|(l, _)| assigns(body, l));
        let restore = |fx: &mut Self| {
            if let Some((l, r)) = before {
                fx.ranges[l.0 as usize] = r;
            }
        };
        let mut step_text = String::new();
        if step_fits && !step.is_empty() {
            let kept = bound_range.map(|(l, _)| (l, self.ranges[l.0 as usize]));
            if body_assigns {
                restore(self);
            }
            let lazy = std::mem::replace(&mut self.lazy, true);
            let mut parts = vec![];
            step.iter().for_each(|s| self.stmt_as_expr(s, &mut parts));
            step_text = parts.join(", ");
            self.lazy = lazy;
            if let Some((l, r)) = kept {
                self.ranges[l.0 as usize] = r;
            }
        }
        // Not earlier: what the condition declares stands in front of the loop.
        self.cx.names.open_scope();
        let needs_label = !step_fits && has_continue(body);
        // Only here: slots of the condition are declared in front of the loop and live on after it.
        self.cx.names.open_scope();
        let label = needs_label.then(|| self.cx.names.local("body"));
        self.line(&match (hard || infinite, step_text.is_empty()) {
            (true, true) => "for (;;) {".to_string(),
            (true, false) => format!("for (;; {step_text}) {{"),
            (false, true) => format!("while ({head}) {{"),
            (false, false) => format!("for (; {head}; {step_text}) {{"),
        });
        self.nested_with(|fx| {
            if hard {
                let c = fx.expr(cond).negated();
                fx.line(&format!("if ({}) break;", c.text));
            }
            fx.loops.push(Loop { label: label.clone() });
            if let Some(label) = &label {
                fx.line(&format!("{label}: {{"));
                fx.nested_with(|fx| fx.bounded_stmts(body, bound_range.map(|(l, _)| l), before.map(|b| b.1)));
                fx.line("}");
            } else {
                fx.bounded_stmts(body, bound_range.map(|(l, _)| l), before.map(|b| b.1));
            }
            fx.loops.pop();
            if body_assigns {
                restore(fx);
            }
            if !step_fits {
                fx.stmts(step);
            }
        });
        self.line("}");
        restore(self);
        self.cx.names.close_scope();
    }

    /// Range of simple expressions without translating them.
    fn quick_range(&self, e: &Expr) -> Range {
        match &e.kind {
            ExprKind::Int(v) => (*v, *v),
            ExprKind::Builtin(b, _) => builtin_range(*b).unwrap_or(ANY_INT),
            ExprKind::Call(f, _) => self.cx.ranges.returned(*f, self.cx.type_range(e.ty)),
            _ => self.place_range(e),
        }
    }

    /// Statements during which `var` has a narrower range, up to its first assignment.
    fn bounded_stmts(&mut self, b: &[Stmt], var: Option<LocalId>, wide: Option<Range>) {
        let mut var = var;
        for s in b {
            if let (Some(l), Some(wide)) = (var, wide) {
                if assigns(std::slice::from_ref(s), l) {
                    // `i += 1` itself still reads the old value.
                    let direct = matches!(&s.kind, StmtKind::Assign(p, _) | StmtKind::OpAssign(p, _, _)
                        if matches!(p.kind, ExprKind::Local(m) if m == l));
                    var = None;
                    if direct {
                        self.stmt(s);
                        self.ranges[l.0 as usize] = wide;
                        continue;
                    }
                    self.ranges[l.0 as usize] = wide;
                }
            }
            self.stmt(s);
        }
    }

    fn for_range(&mut self, var: LocalId, start: &Expr, end: &Expr, step: i64, body: &[Stmt]) {
        if let Some((var, parts, body)) = counted(var, start, end, step, body) {
            if !parts.iter().any(|e| matches!(e.kind, ExprKind::Local(l) if self.facts.assigned[l.0 as usize])) {
                return self.for_step(var, parts, body);
            }
        }
        let mut bounds = self.seq(&[start, end]);
        let (Some(end), Some(start)) = (bounds.pop(), bounds.pop()) else { return };
        self.cx.names.open_scope();
        let name = self.declare(var);
        let i = var.0 as usize;
        // The body gets its own variable if it may change it.
        let own = self.facts.assigned[i];
        let counter = if own { self.cx.names.temp() } else { name.clone() };
        let mut init = format!("let {counter} = {}", start.arg());
        let limit = if end.kind == Kind::Const {
            end.at(prec::SHIFT)
        } else {
            let limit = self.cx.names.local("end");
            init.push_str(&format!(", {limit} = {}", end.arg()));
            limit
        };
        let (compare, last) = if step > 0 {
            ("<", (start.range.0, (end.range.1 - 1).max(start.range.0)))
        } else {
            (">", ((end.range.0 + 1).min(start.range.1), start.range.1))
        };
        let next = match step {
            1 => format!("{counter}++"),
            -1 => format!("{counter}--"),
            s if s > 0 => format!("{counter} += {s}"),
            s => format!("{counter} -= {}", s.unsigned_abs()),
        };
        self.line(&format!("for ({init}; {counter} {compare} {limit}; {next}) {{"));
        self.for_body(var, &name, &counter, last, body);
    }

    /// `for x in range(start, end, step)` where the sign of `step` is only known at run time.
    /// The three parts are constant.
    fn for_step(&mut self, var: LocalId, [start, end, step]: [&Expr; 3], body: &[Stmt]) {
        let (start, end, step) = (self.expr(start), self.expr(end), self.expr(step));
        self.cx.names.open_scope();
        let name = self.declare(var);
        let own = self.facts.assigned[var.0 as usize];
        let counter = if own { self.cx.names.temp() } else { name.clone() };
        // The sum may be too large to be exact, but then it is still beyond `end`.
        let up = format!("{counter} < {}", end.at(prec::SHIFT));
        let down = format!("{counter} > {}", end.at(prec::SHIFT));
        let (test, range) = if step.range.0 > 0 {
            (up, (start.range.0, (end.range.1 - 1).max(start.range.0)))
        } else if step.range.1 < 0 {
            (down, ((end.range.0 + 1).min(start.range.1), start.range.1))
        } else {
            (format!("{} > 0 ? {up} : {down}", step.text), (start.range.0.min(end.range.0), start.range.1.max(end.range.1)))
        };
        self.line(&format!("for (let {counter} = {}; {test}; {counter} += {}) {{", start.text, step.text));
        self.for_body(var, &name, &counter, range, body);
    }

    /// Body and end of a counting loop, whose scope is open.
    fn for_body(&mut self, var: LocalId, name: &str, counter: &str, range: Range, body: &[Stmt]) {
        let i = var.0 as usize;
        let own = self.facts.assigned[i];
        self.ranges[i] = self.known_range(var, if own { ANY_INT } else { range });
        self.nested_with(|fx| {
            if own {
                fx.line(&format!("let {name} = {counter};"));
            }
            fx.loops.push(Loop { label: None });
            fx.stmts(body);
            fx.loops.pop();
        });
        self.line("}");
        self.cx.names.close_scope();
    }

    // -------------------------------------------------------------- errors

    fn try_stmt(&mut self, body: &[Stmt], catches: &[Catch], finally: Option<&[Stmt]>) {
        let Some(finally) = finally else {
            self.line("try {");
            self.nested(body);
            self.catches(catches);
            self.line("}");
            return;
        };
        // Panics end the program without running `finally`; in JavaScript they pass through here.
        let alive = self.variable("true");
        let root = self.cx.error_root();
        self.line("try {");
        self.finally += 1;
        if catches.is_empty() {
            self.nested(body);
        } else {
            self.nested_with(|fx| {
                fx.line("try {");
                fx.nested(body);
                fx.catches(catches);
                fx.line("}");
            });
        }
        self.finally -= 1;
        self.cx.names.open_scope();
        let e = self.cx.names.local("e");
        self.line(&format!("}} catch ({e}) {{"));
        self.indent += 1;
        self.line(&format!("{alive} = {e} instanceof {root};"));
        self.line(&format!("throw {e};"));
        self.indent -= 1;
        self.cx.names.close_scope();
        self.line("} finally {");
        self.nested_with(|fx| {
            fx.line(&format!("if ({alive}) {{"));
            fx.nested(finally);
            fx.line("}");
        });
        self.line("}");
    }

    /// `} catch (e) { ...`, without the closing brace.
    fn catches(&mut self, catches: &[Catch]) {
        self.cx.names.open_scope();
        let single = match catches {
            [c] => c.var,
            _ => None,
        };
        let e = match single {
            Some(var) => self.declare(var),
            None => self.cx.names.local("e"),
        };
        self.line(&format!("}} catch ({e}) {{"));
        self.nested_with(|fx| {
            if let [c] = catches {
                let class = fx.cx.class(c.class);
                fx.line(&format!("if (!({e} instanceof {class})) throw {e};"));
                fx.stmts(&c.body);
                return;
            }
            for (i, c) in catches.iter().enumerate() {
                let class = fx.cx.class(c.class);
                let word = if i == 0 { "if" } else { "} else if" };
                fx.line(&format!("{word} ({e} instanceof {class}) {{"));
                fx.nested_with(|fx| {
                    if let Some(var) = c.var {
                        let name = fx.declare(var);
                        let word = if fx.facts.assigned[var.0 as usize] { "let" } else { "const" };
                        fx.line(&format!("{word} {name} = {e};"));
                    }
                    fx.stmts(&c.body);
                });
            }
            fx.line("} else {");
            fx.indent += 1;
            fx.line(&format!("throw {e};"));
            fx.indent -= 1;
            fx.line("}");
        });
        self.cx.names.close_scope();
    }

    // --------------------------------------------------------- assignments

    /// Text that assigns, without `;`. `stmt`: checks may be written as further statements.
    fn assign(&mut self, place: &Expr, value: &Expr, span: Span, stmt: bool) -> String {
        match &place.kind {
            ExprKind::Local(l) if self.is_inout_self(*l) => {
                let v = self.own(value, Dest::Part);
                let name = self.expr(place).text;
                self.cx.use_set(place.ty);
                format!("{name}.$set({})", v.arg())
            }
            ExprKind::Local(l) => {
                let value = if stmt { self.enter_block(value) } else { value };
                if stmt {
                    if let ExprKind::Binary(op, a, b) = &value.kind {
                        // `i = i + 1`
                        if matches!(a.kind, ExprKind::Local(m) if m == *l) && !self.hoists(b) {
                            return self.op_assign(place, *op, b, span, true);
                        }
                    }
                }
                let v = self.own(value, Dest::Local(*l));
                let name = self.expr(place).text;
                self.store(place, name, &v)
            }
            ExprKind::Global(g) => {
                let value = if stmt { self.enter_block(value) } else { value };
                let v = self.own(value, Dest::Store);
                self.store(place, self.cx.globals[g.0 as usize].clone(), &v)
            }
            ExprKind::DictIndex(d, k) => {
                let mut done = self.seq(&[d]);
                self.before(k, &mut done);
                let key = self.own(k, Dest::Store);
                done.push(key);
                self.before(value, &mut done);
                let v = self.own(value, Dest::Store);
                format!("{}.set({}, {})", done[0].object(), done[1].arg(), v.arg())
            }
            ExprKind::Index { list, index, unchecked } => {
                let at = self.at(place.span);
                let mut done = self.seq(&[list]);
                self.before(index, &mut done);
                let i = self.index_value(index);
                done.push(i);
                self.before(value, &mut done);
                let mut v = self.own(value, Dest::Store);
                if self.is_bytes(list) {
                    v = match v.text.as_str() {
                        "true" => Js::int(1),
                        "false" => Js::int(0),
                        _ => Js::new(format!("{} ? 1 : 0", v.at(prec::NULLISH)), prec::ASSIGN, v.kind.max(Kind::Pure)),
                    };
                }
                if *unchecked {
                    return self.store(place, format!("{}[{}]", done[0].object(), done[1].arg()), &v);
                }
                // The bounds are checked after the value was evaluated.
                let mut list = done.remove(0);
                let mut index = done.remove(0);
                if v.kind > Kind::Panics {
                    // Constants stay; everything else could be changed by the value.
                    list = self.keep(list);
                    index = self.keep(index);
                    v = self.keep(v);
                } else if list.kind > Kind::Read {
                    list = self.keep(list);
                }
                if stmt && !self.loops.is_empty() && self.cx.bare_throws && index.range.0 >= 0 && index.kind <= Kind::Read {
                    // See `$fatal`.
                    if v.kind > Kind::Pure {
                        v = self.keep(v);
                    }
                    let (xs, i) = (list.object(), index.arg());
                    let (index_var, length) = (self.cx.rt("$index"), self.cx.rt("$length"));
                    self.line(&format!("if ({i} >= {xs}.length) {{"));
                    self.line(&format!("  {index_var} = {i};"));
                    self.line(&format!("  {length} = {xs}.length;"));
                    self.line(&format!("  throw {at};"));
                    self.line("}");
                    return self.store(place, format!("{xs}[{i}]"), &v);
                }
                let i = self.checked_index(&list, &index, &at);
                self.store(place, format!("{}[{i}]", list.object()), &v)
            }
            // Fields and tuple elements.
            _ => {
                let part = matches!(self.cx.facts.root(self.cx.p, self.id, place), Root::Local(_));
                let dest = if part { Dest::Part } else { Dest::Store };
                let mut done = vec![];
                let base = match &place.kind {
                    ExprKind::Field(b, _) | ExprKind::TupleField(b, _) => &**b,
                    _ => place,
                };
                if stmt && self.may_move(base, [value]) {
                    let base = self.steady(base);
                    let v = self.own(value, dest);
                    let v = self.keep(v);
                    let target = self.member(&base, place);
                    return self.store(place, target.text, &v);
                }
                done.push(self.expr(base));
                self.before(value, &mut done);
                let v = self.own(value, dest);
                let target = self.member(&done[0], place);
                self.store(place, target.text, &v)
            }
        }
    }

    /// `$set` for the struct and for those inside it that a method can be working on.
    fn use_set_within(&mut self, ty: TypeId) {
        self.cx.use_set(ty);
        let Type::Struct(id) = self.ty(ty) else { return };
        for f in &self.cx.p.structs[id.0 as usize].fields {
            if matches!(self.ty(f.ty), Type::Struct(inner) if self.facts.held.contains(inner)) {
                self.use_set_within(f.ty);
            }
        }
    }

    /// `target = v`. While a method that modifies `self` runs, the struct it was called on is replaced by
    /// giving the object new contents: `self` stays the variable or element, as in native code.
    fn store(&mut self, place: &Expr, target: String, v: &Js) -> String {
        if self.cx.facts.held(self.cx.p, self.id, place) {
            self.use_set_within(place.ty);
            return format!("{target} = {}({target}, {})", self.cx.rt("$put"), v.arg());
        }
        format!("{target} = {}", v.arg())
    }

    /// Whether the evaluation of `later` can put another object where the struct `place` is stored.
    fn may_move<'e>(&self, place: &Expr, later: impl IntoIterator<Item = &'e Expr>) -> bool {
        if !self.is_part(place) {
            return false;
        }
        let root = self.cx.facts.root(self.cx.p, self.id, place);
        let p = self.cx.p;
        let mut moves = false;
        for e in later {
            crate::analysis::walk_expr(e, &mut |_| {}, &mut |e| match &e.kind {
                ExprKind::Call(f, args) => {
                    let same = |a| self.cx.facts.root(p, self.id, a) == root;
                    moves |= root == Root::Shared || (p.funcs[f.0 as usize].self_inout && args.first().is_some_and(same));
                }
                ExprKind::CallVirtual(..) | ExprKind::CallClosure(..) | ExprKind::CallExtern(..) => {
                    moves |= root == Root::Shared
                }
                ExprKind::Block(..) => moves = true,
                _ => {}
            });
        }
        moves && root != Root::Fresh
    }

    /// Call of a method that modifies its receiver, while the arguments may replace the receiver.
    fn receiver_may_move(&self, call: &Expr) -> bool {
        match &call.kind {
            ExprKind::Call(f, args) if self.cx.p.funcs[f.0 as usize].self_inout => {
                args.first().is_some_and(|a| self.may_move(a, &args[1..]))
            }
            _ => false,
        }
    }

    /// Whether the value is stored within a variable or element, not as a reference.
    fn is_part(&self, place: &Expr) -> bool {
        matches!(self.ty(place.ty), Type::Struct(_) | Type::Tuple(_) | Type::Optional(_))
    }

    /// The place of a struct with everything inside evaluated now, except for the final access.
    fn steady(&mut self, place: &Expr) -> Js {
        if !self.is_part(place) {
            let js = self.expr(place);
            return self.keep(js);
        }
        match &place.kind {
            ExprKind::Field(b, _) | ExprKind::TupleField(b, _) => {
                let base = self.steady(b);
                self.member(&base, place)
            }
            ExprKind::Unwrap { expr, checked: false } => self.steady(expr),
            ExprKind::Index { list, index, unchecked } => {
                let at = self.at(place.span);
                let list = self.expr(list);
                let list = self.keep(list);
                let index = self.index_value(index);
                let index = self.keep(index);
                let index = if *unchecked { index.arg() } else { self.checked_index(&list, &index, &at) };
                Js::call(format!("{}[{index}]", list.object()), Kind::Panics)
            }
            ExprKind::DictIndex(d, k) => {
                let at = self.at(place.span);
                let dict = self.expr(d);
                let dict = self.keep(dict);
                let key = self.expr(k);
                let key = self.keep(key);
                let show = self.key_text(k.ty);
                Js::call(format!("{}.at({}, {at}{show})", dict.object(), key.arg()), Kind::Panics)
            }
            ExprKind::Local(_) | ExprKind::Global(_) => self.expr(place),
            _ => {
                let js = self.expr(place);
                self.keep(js)
            }
        }
    }

    /// `base.field` or `base[i]` for a place of that form.
    pub fn member(&mut self, base: &Js, place: &Expr) -> Js {
        let kind = if base.kind <= Kind::Read { Kind::Read } else { base.kind };
        match &place.kind {
            ExprKind::Field(b, i) => {
                let name = self.cx.field(b.ty, *i);
                Js::call(format!("{}.{name}", base.object()), kind)
            }
            ExprKind::TupleField(_, i) => {
                let kind = if base.kind == Kind::Const { Kind::Const } else { kind };
                Js::call(format!("{}[{i}]", base.object()), kind)
            }
            _ => base.clone(),
        }
    }

    /// A place that can be mentioned twice. May emit statements, so not for use in expressions
    /// unless the place is a local, a global or a field of something simple. `firm`: statements that
    /// may change variables come before the place is used.
    fn target(&mut self, place: &Expr, firm: bool) -> Target {
        let most = if firm { Kind::Const } else { Kind::Read };
        match &place.kind {
            ExprKind::Field(b, _) | ExprKind::TupleField(b, _) => {
                let mut base = self.expr(b);
                if base.kind > most {
                    base = self.keep(base);
                }
                Target { object: self.member(&base, place).text, index: None, read: None }
            }
            ExprKind::Index { list, index, unchecked } => {
                let at = self.at(place.span);
                let mut done = self.seq(&[list]);
                self.before(index, &mut done);
                let mut i = self.index_value(index);
                let mut list = done.remove(0);
                if list.kind > most || i.kind == Kind::Effect {
                    list = self.keep(list);
                }
                if !unchecked && self.is_number(place.ty) && crate::expr::quick_index(&i) {
                    if i.kind > most {
                        i = self.keep(Js { range: i.range, ..i });
                    }
                    let read = Js::call(format!("{}[{}]", list.object(), i.arg()), Kind::Read);
                    let read = self.or_out_of_range(&read, &list, &i, &at);
                    return Target { object: list.object(), index: Some(i), read: Some(read) };
                }
                if !unchecked {
                    i = Js::call(self.checked_index(&list, &i, &at), Kind::Panics);
                }
                Target { object: list.object(), index: Some(i), read: None }
            }
            ExprKind::DictIndex(d, k) => {
                let at = self.at(place.span);
                let mut done = self.seq(&[d]);
                self.before(k, &mut done);
                let key = k.ty;
                let k = self.expr(k);
                let mut d = done.remove(0);
                if d.kind > most || k.kind == Kind::Effect {
                    d = self.keep(d);
                }
                let d = d.object();
                let show = self.key_text(key);
                let slot = Js::call(format!("{d}.slot({}, {at}{show})", k.arg()), Kind::Panics);
                self.cx.rt("$Dict");
                Target { object: format!("{d}.vals"), index: Some(slot), read: None }
            }
            _ => Target { object: self.expr(place).text, index: None, read: None },
        }
    }

    /// Computes the index now, so that the target can be written several times.
    fn fix(&mut self, target: &mut Target) {
        if let Some(i) = target.index.take() {
            target.index = Some(if i.kind > Kind::Read { self.keep(i) } else { i });
        }
    }

    fn op_assign(&mut self, place: &Expr, op: BinOp, value: &Expr, span: Span, stmt: bool) -> String {
        let at = self.at(span);
        let range = self.place_range(place);
        let mut kept = None;
        let (mut target, mut v);
        if let Some((moved, old, operand)) = self.moved_target(place, value) {
            (target, v) = (moved, operand);
            kept = Some(Js { range, ..old });
        } else {
            let hoists = self.hoists(value);
            target = self.target(place, hoists);
            if hoists {
                // The old value is read before the operand is evaluated.
                self.fix(&mut target);
                let old = self.keep(target.read());
                kept = Some(Js { range, ..old });
            }
            v = self.expr(value);
        }
        let old = |t: &Target| kept.clone().unwrap_or_else(|| Js { range, ..t.read() });
        let current = old(&target);
        if self.ty(place.ty) == &Type::Int(IntKind::I64) {
            if let Some((_, raw)) = crate::expr::relax(op, &current, &v) {
                v = raw;
            }
        }
        let (raw, limits) = self.arith(op, place.ty, &current, &v, &at);
        // Whether the plain JavaScript operator gives the result, so that `x += v` does.
        let compound = kept.is_none() && target.read.is_none() && raw.text == Js::binary(&current, op_text(op), &v, op_prec(op)).text;
        let write_compound = |t: &Target| match (op, v.text.as_str()) {
            (BinOp::Add, "1") => format!("{}++", t.text()),
            (BinOp::Sub, "1") => format!("{}--", t.text()),
            _ => format!("{} {}= {}", t.text(), op_text(op), v.arg()),
        };
        if limits.is_none() && compound {
            return write_compound(&target);
        }
        if let (true, Some(limits), ExprKind::Local(l)) = (stmt, limits, &place.kind) {
            if !self.loops.is_empty() && self.cx.bare_throws && !self.facts.captured[l.0 as usize] {
                // See `$fatal`: a call with a hidden `throw` in a loop costs V8 its best optimizations.
                let name = target.text();
                let first = if compound { write_compound(&target) } else { format!("{name} = {}", raw.arg()) };
                self.line(&format!("{first};"));
                let mut tests = vec![];
                if raw.range.1 > limits.1 {
                    tests.push(format!("{name} > {}", limits.1));
                }
                if raw.range.0 < limits.0 {
                    tests.push(format!("{name} < {}", limits.0));
                }
                return format!("if ({}) throw {at}", tests.join(" || "));
            }
        }
        // The target appears on both sides.
        self.fix(&mut target);
        let current = old(&target);
        let (raw, limits) = self.arith(op, place.ty, &current, &v, &at);
        let result = self.check(raw, limits, &at);
        format!("{} = {}", target.text(), result.arg())
    }

    /// The operand of `place.field op= value` can put another struct at `place`: that one is changed then.
    /// Returns the field after the operand, its value before, and the operand.
    fn moved_target(&mut self, place: &Expr, value: &Expr) -> Option<(Target, Js, Js)> {
        let (ExprKind::Field(b, _) | ExprKind::TupleField(b, _)) = &place.kind else { return None };
        if !self.may_move(b, [value]) {
            return None;
        }
        let base = self.steady(b);
        let member = self.member(&base, place);
        let old = self.keep(member.clone());
        let v = self.expr(value);
        let v = self.keep(v);
        Some((Target { object: member.text, index: None, read: None }, old, v))
    }

    fn str_append(&mut self, place: &Expr, value: &Expr) -> String {
        if let Some((target, old, v)) = self.moved_target(place, value) {
            return format!("{} = {} + {}", target.text(), old.text, v.at(prec::MUL));
        }
        let hoists = self.hoists(value);
        let mut target = self.target(place, hoists);
        if hoists {
            self.fix(&mut target);
            let old = self.keep(target.read());
            let v = self.expr(value);
            return self.append_after(place, target, old, v);
        }
        let v = self.expr(value);
        if v.kind == Kind::Effect && target.index.is_some() {
            let old = self.keep(target.read());
            return self.append_after(place, target, old, v);
        }
        format!("{} += {}", target.text(), v.arg())
    }

    /// The operand may have changed the list or dict, so the element is looked up again. The front end has put
    /// the list and the index in variables then.
    fn append_after(&mut self, place: &Expr, mut target: Target, old: Js, v: Js) -> String {
        let simple = |e: &Expr| matches!(e.kind, ExprKind::Local(_) | ExprKind::Int(_) | ExprKind::Str(_));
        let mut v = v;
        if matches!(&place.kind, ExprKind::Index { list: a, index: b, .. } | ExprKind::DictIndex(a, b) if simple(a) && simple(b)) {
            v = self.keep(v);
            target = self.target(place, false);
        }
        format!("{} = {} + {}", target.text(), old.text, v.at(prec::MUL))
    }
}

/// The left side of `op=`.
struct Target {
    /// The whole place, or the object that `index` belongs to.
    object: String,
    index: Option<Js>,
    /// How to read the old value when that is not the same as `text`.
    read: Option<Js>,
}

impl Target {
    fn text(&self) -> String {
        match &self.index {
            Some(i) => format!("{}[{}]", self.object, i.arg()),
            None => self.object.clone(),
        }
    }
    fn read(&self) -> Js {
        if let Some(read) = &self.read {
            return read.clone();
        }
        Js::call(self.text(), self.index.as_ref().map_or(Kind::Read, |i| i.kind.max(Kind::Read)))
    }
}

pub fn op_text(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div | BinOp::FloorDiv => "/",
        BinOp::Mod => "%",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        BinOp::Eq => "===",
        BinOp::Ne => "!==",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
    }
}

pub fn op_prec(op: BinOp) -> u8 {
    match op {
        BinOp::Add | BinOp::Sub => prec::ADD,
        BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod => prec::MUL,
        BinOp::BitAnd => prec::BIT_AND,
        BinOp::BitOr => prec::BIT_OR,
        BinOp::BitXor => prec::BIT_XOR,
        BinOp::Shl | BinOp::Shr => prec::SHIFT,
        BinOp::Eq | BinOp::Ne => prec::EQ,
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => prec::REL,
    }
}

/// Whether the end of the block is never reached.
fn always_leaves(b: &[Stmt]) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Return(_) | StmtKind::Raise(_) | StmtKind::Break | StmtKind::Continue => true,
        StmtKind::If(_, a, b) => always_leaves(a) && always_leaves(b),
        StmtKind::Block(b) => always_leaves(b),
        StmtKind::Loop { cond, body, .. } => matches!(cond.kind, ExprKind::Bool(true)) && !has_break(body),
        StmtKind::Try { body, catches, finally } => {
            (always_leaves(body) && catches.iter().all(|c| always_leaves(&c.body)))
                || finally.as_ref().is_some_and(|f| always_leaves(f))
        }
        StmtKind::Expr(e) => matches!(e.kind, ExprKind::Builtin(Builtin::Panic | Builtin::Exit, _)),
        _ => false,
    })
}

/// `break` that belongs to the loop around `b`.
fn has_break(b: &[Stmt]) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Break => true,
        StmtKind::If(_, a, b) => has_break(a) || has_break(b),
        StmtKind::Block(b) => has_break(b),
        StmtKind::Try { body, catches, finally } => {
            has_break(body)
                || catches.iter().any(|c| has_break(&c.body))
                || finally.as_ref().is_some_and(|f| has_break(f))
        }
        _ => false,
    })
}

/// Whether a statement assigns the local. Closures cannot: callers exclude captured locals.
fn assigns(b: &[Stmt], l: LocalId) -> bool {
    let mut found = false;
    walk_block(
        b,
        &mut |s| {
            if let StmtKind::Assign(p, _) | StmtKind::OpAssign(p, _, _) | StmtKind::StrAppend(p, _) = &s.kind {
                found |= matches!(p.kind, ExprKind::Local(m) if m == l);
            }
        },
        &mut |_| {},
    );
    found
}

/// `continue` that belongs to the loop around `b`.
fn has_continue(b: &[Stmt]) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Continue => true,
        StmtKind::If(_, a, b) => has_continue(a) || has_continue(b),
        StmtKind::Block(b) => has_continue(b),
        StmtKind::Try { body, catches, finally } => {
            has_continue(body)
                || catches.iter().any(|c| has_continue(&c.body))
                || finally.as_ref().is_some_and(|f| has_continue(f))
        }
        _ => false,
    })
}

pub fn fits_int32(r: Range) -> bool {
    r.0 >= INT32.0 && r.1 <= INT32.1
}

/// Sema counts the rounds of `for x in range(start, end, step)` with a variable step:
/// `for k in 0..rounds { x = start + k * step; ... }`. Gives `(x, start, end, step, ...)`.
fn counted<'e>(
    k: LocalId,
    first: &Expr,
    rounds: &'e Expr,
    by: i64,
    body: &'e [Stmt],
) -> Option<(LocalId, [&'e Expr; 3], &'e [Stmt])> {
    fn binary(e: &Expr, op: BinOp) -> Option<(&Expr, &Expr)> {
        match &e.kind {
            ExprKind::Binary(o, a, b) if *o == op => Some((a, b)),
            _ => None,
        }
    }
    let int = |e: &Expr, v: i128| matches!(e.kind, ExprKind::Int(w) if w == v);
    let same = |a: &Expr, b: &Expr| match (&a.kind, &b.kind) {
        (ExprKind::Local(a), ExprKind::Local(b)) => a == b,
        (ExprKind::Int(a), ExprKind::Int(b)) => a == b,
        _ => false,
    };
    let (value, body) = body.split_first()?;
    let StmtKind::Let(x, Some(value)) = &value.kind else { return None };
    let (start, offset) = binary(value, BinOp::Add)?;
    let (counter, step) = binary(offset, BinOp::Mul)?;
    if by != 1 || !int(first, 0) || !matches!(counter.kind, ExprKind::Local(l) if l == k) || assigns_or_reads(body, k) {
        return None;
    }
    // step > 0 ? (end > start ? (end - start - 1) / step + 1 : 0) : (start > end ? (start - end - 1) / -step + 1 : 0)
    let ExprKind::Cond(up, a, b) = &rounds.kind else { return None };
    let (s, zero) = binary(up, BinOp::Gt)?;
    if !same(s, step) || !int(zero, 0) {
        return None;
    }
    let count = |e: &'e Expr, down: bool| -> Option<&'e Expr> {
        let ExprKind::Cond(some, n, none) = &e.kind else { return None };
        let (high, low) = binary(some, BinOp::Gt)?;
        let (n, one) = binary(n, BinOp::Add)?;
        let (n, by) = binary(n, BinOp::FloorDiv)?;
        let (n, one2) = binary(n, BinOp::Sub)?;
        let (h, l) = binary(n, BinOp::Sub)?;
        let by = match &by.kind {
            ExprKind::Unary(UnOp::Neg, by) if down => by,
            _ if !down => by,
            _ => return None,
        };
        let fits = same(h, high) && same(l, low) && same(by, step) && int(one, 1) && int(one2, 1) && int(none, 0);
        let (from, to) = if down { (high, low) } else { (low, high) };
        (fits && same(from, start)).then_some(to)
    };
    let end = count(a, false)?;
    same(count(b, true)?, end).then_some((*x, [start, end, step], body))
}

fn assigns_or_reads(b: &[Stmt], l: LocalId) -> bool {
    let mut found = assigns(b, l);
    crate::analysis::walk_block(b, &mut |_| {}, &mut |e| match &e.kind {
        ExprKind::Local(m) => found |= *m == l,
        ExprKind::Closure { captures, .. } => found |= captures.contains(&l),
        _ => {}
    });
    found
}

/// Results of builtins that are limited by memory or by definition.
pub fn builtin_range(b: Builtin) -> Option<Range> {
    use Builtin::*;
    const COUNT: i128 = 1 << 32;
    Some(match b {
        StrLen | ListLen | DictLen | SetLen | StrOffEnd | StrOffNext => (0, COUNT),
        StrFind | StrRFind | DictNext | SetNext => (-1, COUNT),
        StrCmp => (-1, 1),
        StrOrd => (0, 0x10ffff),
        HashInt | HashStr | HashFloat | HashRef | HashFn | HashCombine => (0, u32::MAX as i128),
        Entropy => (-1, u32::MAX as i128),
        RefId => (1, 1 << 52),
        FnId => (0, 0),
        _ => return None,
    })
}
