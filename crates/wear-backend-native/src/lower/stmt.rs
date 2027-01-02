//! Statements and control flow.

use super::data::TEXT;
use super::func::{After, Char, Ctx, Exit, Handler, Held, Home, Kind as Keeps, Lower, Mode};
use super::place::Place;
use super::val::{Own, Regs, Val, Xs, X};
use crate::mir::*;
use crate::rt::Rt;
use std::rc::Rc;
use wear_backend_c::effects::{self, Sum, W, WL};
use wear_ir::walk::{self, Node};
use wear_ir::*;
use wear_syntax::source::Span;

impl<'a> Lower<'a> {
    pub fn stmts(&mut self, b: &'a [Stmt]) {
        for (i, s) in b.iter().enumerate() {
            if self.dead {
                break; // nothing can jump into the middle of a block
            }
            let mark = self.o.b.temp_mark();
            self.stmt(s, &b[i + 1..]);
            self.o.b.free_temps(mark);
            if !self.dead {
                self.end_hidden(s);
            }
        }
    }

    /// Releases the hidden variables that are not used after the statement.
    fn end_hidden(&mut self, s: &Stmt) {
        for l in self.ends.after(s) {
            if let (Keeps::Owned(uid), false) = (self.kind_of(l), self.pins.contains(&l)) {
                self.release_holds(&[uid]);
            }
        }
    }

    pub fn scope(&mut self, b: &'a [Stmt]) {
        self.open();
        self.stmts(b);
        self.close();
    }

    fn stmt(&mut self, s: &'a Stmt, rest: &'a [Stmt]) {
        match &s.kind {
            StmtKind::Let(l, value) => self.let_stmt(*l, value.as_ref(), rest),
            StmtKind::Assign(place, value) => self.assign(place, value),
            StmtKind::OpAssign(place, op, value) => self.op_assign(place, *op, value, s.span),
            StmtKind::StrAppend(place, value) => self.str_append(place, value),
            StmtKind::Expr(e) => {
                let v = self.expr(e);
                if !self.dead {
                    self.discard(v);
                }
            }
            StmtKind::If(c, a, b) => self.if_stmt(c, a, b),
            StmtKind::Loop { cond, body, step } => self.loop_stmt(cond, body, step),
            StmtKind::ForRange { var, start, end, step, body } => self.for_range(*var, start, end, *step, body),
            StmtKind::Break => self.exit(Exit::Break, None),
            StmtKind::Continue => self.exit(Exit::Continue, None),
            StmtKind::Return(value) => self.return_stmt(value.as_ref()),
            StmtKind::Raise(e) => {
                let v = self.expr(e);
                if self.dead {
                    return;
                }
                let v = self.own(v);
                let x = self.take(&v);
                self.o.store_x(Kind::I64, error(), x[0], Mem::Global);
                let pad = self.pad();
                self.o.b.jump(pad);
                self.dead = true;
            }
            StmtKind::Try { body, catches, finally } => match finally {
                Some(f) => self.try_finally(body, catches, f),
                None => self.try_catch(body, catches),
            },
            StmtKind::Print { parts, stderr } => self.print(parts, if *stderr { 2 } else { 1 }),
            StmtKind::Block(b) => self.scope(b),
        }
    }

    // ----------------------------------------------------------- variables

    /// The leaves in registers of their own, for a variable that changes.
    fn registers(&mut self, v: &Val) -> Xs {
        let l = self.layout(v.ty);
        v.x.iter()
            .zip(&l.leaves)
            .map(|(x, leaf)| match *x {
                X::V(r) if v.regs == Regs::Fresh => X::V(r),
                x => {
                    let d = self.o.b.v(leaf.kind.class());
                    self.o.set(d, x);
                    X::V(d)
                }
            })
            .collect()
    }

    fn let_stmt(&mut self, l: LocalId, value: Option<&'a Expr>, rest: &'a [Stmt]) {
        let local = &self.f.locals[l.0 as usize];
        let ty = local.ty;
        if ty == TypeTable::UNIT {
            if let Some(e) = value {
                let v = self.expr(e);
                if !self.dead {
                    self.discard(v);
                }
            }
            return;
        }
        if !local.boxed {
            if let Some(Expr { kind: ExprKind::New(c), .. }) = value {
                return self.let_new(l, *c, rest);
            }
        }
        if let (false, false, Some(Expr { kind: ExprKind::Builtin(b, args), span, .. })) =
            (local.boxed, local.mutated, value)
        {
            if matches!(b, Builtin::StrOffChar | Builtin::StrIndex) {
                return self.let_char(l, *b, args, *span);
            }
        }
        let rc = self.is_rc(ty);
        if let Some(roots) = self.cursors.roots.get(&l) {
            self.pins.extend(roots); // the first value must not move them either
        }
        let v = match value {
            Some(e) => self.expr(e),
            None => Val { own: if rc { Own::Owned } else { Own::None }, ..self.nothing(ty) },
        };
        if self.dead {
            return;
        }
        if local.boxed {
            let v = self.own(v);
            let x = self.take(&v);
            return self.new_cell(l, &x);
        }
        // Nobody else may change or clear the registers of a variable.
        let own = local.mutated || v.regs == Regs::Mutable;
        if !rc {
            let x = if own { self.registers(&v) } else { v.x.clone() };
            self.release_holds(&v.holds);
            return self.plain_variable(l, x, Keeps::Plain);
        }
        if self.cursors.contains(l) {
            let v = self.read(v);
            let x = if own { self.registers(&v) } else { v.x.clone() };
            self.release_holds(&v.holds);
            return self.plain_variable(l, x, Keeps::Borrowed);
        }
        // A variable that never changes can borrow, if what it was read from stays as it is for the
        // rest of the block.
        if v.own == Own::Borrowed && !local.mutated && v.holds.is_empty() && self.stable(&v, rest) {
            let x = if own { self.registers(&v) } else { v.x.clone() };
            self.pins.extend(&v.uses);
            return self.plain_variable(l, x, Keeps::Borrowed);
        }
        let v = self.own(v);
        let x = self.registers(&v);
        self.take(&v);
        self.own_variable(l, x);
    }

    /// `ch = text[i]` and the variable of `for ch in text`.
    fn let_char(&mut self, l: LocalId, b: Builtin, args: &'a [Expr], span: Span) {
        let vals = self.reads(args);
        if self.dead {
            return;
        }
        let (s, i) = (vals[0].x[0], vals[1].x[0]);
        let (name, byte, at);
        if b == Builtin::StrOffChar {
            let a = self.text_at(s, i);
            byte = self.o.b.load(Kind::U8, a, Mem::Const);
            name = self.o.b.int();
            self.ascii_text(name, byte);
            let wide = self.o.b.cold_block();
            let next = self.o.b.block();
            self.o.b.inst(Inst::Exit { c: is_wide(byte), to: wide });
            self.o.b.jump(next);
            self.o.b.begin(wide);
            let args = self.o.args(&[s, i]);
            self.o.b.call(Callee::Sym(Rt::wr_str_off_char.sym()), args, vec![name], true);
            self.o.b.jump(next);
            self.o.b.begin(next);
            at = Some((s, i));
        } else {
            let mut args = self.o.args(&[s, i]);
            args.push(Arg::Int(self.loc(span) as i64));
            name = self.o.b.call_int(Rt::wr_str_index.sym(), args);
            byte = self.o.b.load(Kind::U8, Addr::v(name, TEXT as i32), Mem::Const);
            at = None;
        }
        let uid = self.push(Held::Char { byte, s: name });
        self.release_all_holds(&vals);
        self.chars.push(Char { local: l, byte, at });
        self.set_home(l, Home::Regs(Xs::one(X::V(name))), Keeps::Owned(uid));
    }

    /// Address of a byte of a text.
    pub fn text_at(&mut self, s: X, off: X) -> Addr {
        let s = self.o.reg(s);
        match off {
            X::I(n) if n < 1 << 30 => Addr::v(s, (n + TEXT as i64) as i32),
            off => Addr { base: Base::V(s), index: Some((self.o.reg(off), 1)), disp: TEXT as i32 },
        }
    }

    /// The static text with one character of ASCII.
    pub fn ascii_text(&mut self, d: V, byte: V) {
        // An entry of the table has 40 bytes.
        let five = self.o.b.lea(Addr { base: Base::V(byte), index: Some((byte, 4)), disp: 0 });
        let a = Addr { base: Base::Sym(Rt::wr_ascii.sym()), index: Some((five, 8)), disp: 0 };
        self.o.b.inst(Inst::Lea { d, a });
    }

    /// The variable with the first byte of a character.
    pub fn char_byte(&self, e: &Expr) -> Option<V> {
        let ExprKind::Local(l) = e.kind else { return None };
        self.chars.iter().rfind(|c| c.local == l).map(|c| c.byte)
    }

    /// Nothing in `rest` can end the life of the borrowed value.
    fn stable(&mut self, v: &Val, rest: &'a [Stmt]) -> bool {
        if v.fixed {
            return true;
        }
        if v.slots.iter().any(|t| self.u.fx.del_sum().kills.contains(t.0 as usize)) {
            return false;
        }
        let hidden = |l: LocalId| self.f.locals[l.0 as usize].hidden;
        let observable = self.u.t.is_observable(v.ty);
        if v.movable.is_some_and(|l| !self.pins.contains(&l) && (!observable || hidden(l))) {
            return false; // moving is as cheap and lets the new variable be moved on
        }
        if observable && v.uses.iter().any(|l| hidden(*l)) {
            return false; // the hidden variable must not outlive its last use
        }
        let changing: Vec<LocalId> = v.uses.iter().copied().filter(|l| self.f.locals[l.0 as usize].mutated).collect();
        if v.slots.is_empty() && changing.is_empty() {
            return true;
        }
        for s in rest {
            if !v.slots.is_empty() {
                let sum = self.stmt_sum(s);
                if v.slots.iter().any(|t| sum.kills.contains(t.0 as usize)) {
                    return false;
                }
            }
            if changing.iter().any(|l| assigns(self.u.p, s, *l)) {
                return false;
            }
        }
        true
    }

    fn stmt_sum(&mut self, s: &'a Stmt) -> Rc<Sum> {
        let (fx, f) = (self.u.fx, self.f);
        self.sums.entry(s as *const Stmt).or_insert_with(|| Rc::new(fx.stmt_sum(f, s))).clone()
    }

    /// `x = New(C)` followed by the first assignments to its fields.
    fn let_new(&mut self, l: LocalId, c: ClassId, rest: &'a [Stmt]) {
        for s in rest {
            let (value, field) = match &s.kind {
                StmtKind::Assign(place, v) => match &place.kind {
                    ExprKind::Field(base, i) if is_local(base, l) => (v, Some(*i)),
                    _ => break,
                },
                StmtKind::Let(_, Some(v)) => (v, None),
                _ => break,
            };
            if mentions(value, l) || self.raises(Node::Expr(value)) {
                break;
            }
            if let Some(i) = field {
                self.fresh.insert((l, i));
            }
        }
        let p = self.new_object(c, Some(l));
        // A constructor that can end with an error.
        if self.f.raises && matches!(rest.last(), Some(Stmt { kind: StmtKind::Return(Some(e)), .. }) if is_local(e, l)) {
            if let Some(made) = self.u.lay.made(c) {
                self.o.b.store(Kind::U8, Addr::v(p, made as i32), Opnd::I(0), Mem::Field);
                self.unmade = Some((l, made));
            }
        }
        self.own_variable(l, Xs::one(X::V(p)));
    }

    /// A new object. References start as null, except those of fields that are stored first thing.
    pub fn new_object(&mut self, c: ClassId, local: Option<LocalId>) -> V {
        let class = &self.u.p.classes[c.0 as usize];
        let object = self.u.lay.class(c);
        let p = self.o.alloc(object.size);
        let b = &mut self.o.b;
        b.store(Kind::U32, Addr::v(p, 0), Opnd::I(1), Mem::Field);
        b.store(Kind::U32, Addr::v(p, 4), Opnd::I(self.u.t.cid[c.0 as usize] as i32), Mem::Field);
        if self.u.t.weak[c.0 as usize] {
            b.store(Kind::I64, Addr::v(p, 8), Opnd::I(0), Mem::Field);
        }
        if let Some(made) = self.u.lay.made(c) {
            b.store(Kind::U8, Addr::v(p, made as i32), Opnd::I(1), Mem::Field);
        }
        for (i, f) in class.fields.iter().enumerate() {
            if !self.is_rc(f.ty) || local.is_some_and(|l| self.fresh.contains(&(l, i as u32))) {
                continue;
            }
            let l = self.layout(f.ty);
            self.o.clear(&l, Addr::v(p, object.fields[i] as i32), Mem::Field);
        }
        p
    }

    fn raises(&self, node: Node) -> bool {
        let p = self.u.p;
        let mut found = false;
        let mut check = |e: &Expr| {
            found |= match &e.kind {
                ExprKind::Call(f, _) => p.funcs[f.0 as usize].raises,
                ExprKind::CallVirtual(s, _) => p.slots[s.0 as usize].raises,
                ExprKind::CallClosure(..) => p.any_closure_raises,
                ExprKind::DictIndex(..) | ExprKind::DictLit(_) | ExprKind::SetLit(_) | ExprKind::Block(..) => true,
                ExprKind::Builtin(b, args) => args.first().is_some_and(|a| match p.types.get(a.ty) {
                    Type::Dict(k, _) | Type::Set(k) => self.u.fx.key_raises(*k),
                    _ => *b == Builtin::Panic,
                }),
                _ => false,
            }
        };
        walk::each_expr(node, &mut check);
        found
    }

    // ---------------------------------------------------------- assignment

    fn in_frame(&self, l: LocalId) -> bool {
        matches!(self.locals[l.0 as usize].as_ref().map(|i| &i.home), None | Some(Home::Regs(_) | Home::Slot(_)))
    }

    fn assign(&mut self, place: &'a Expr, value: &'a Expr) {
        // `s = s + x` is `s += x`, unless `x` changes `s`.
        if place.ty == TypeTable::STR {
            if let ExprKind::Builtin(Builtin::StrConcat, args) = &value.kind {
                let private = effects::is_private(self.u.t, self.f, place);
                let same = args.len() > 1 && same_simple_place(place, &args[0]);
                if same && args[1..].iter().all(|a| self.flags(a) & if private { WL } else { W } == 0) {
                    let parts: Vec<&'a Expr> = args[1..].iter().collect();
                    return self.append(place, &parts);
                }
            }
        }
        let ty = place.ty;
        let rc = self.is_rc(ty);
        let lay = self.layout(ty);
        match &place.kind {
            ExprKind::Local(l) if self.in_frame(*l) => {
                let v = self.expr(value);
                if self.dead {
                    return;
                }
                let target = self.home_place(*l);
                if !rc {
                    self.store_place(target, &lay, &v.x);
                    return self.release_holds(&v.holds);
                }
                if self.kind_of(*l) == Keeps::Borrowed {
                    let v = self.read(v); // a cursor
                    self.store_place(target, &lay, &v.x);
                    return self.release_holds(&v.holds);
                }
                // The new value may be computed from the old one, so it must exist before the release.
                let v = self.own(v);
                let x = self.take(&v);
                let old = self.load_place(target, &lay);
                // A value that still uses the registers of the variable would be lost.
                let x = if x.iter().any(|x| old.contains(x) && matches!(x, X::V(_))) { self.o.copy(&x, &lay) } else { x };
                self.o.release(&lay, &old, true);
                self.store_place(target, &lay, &x);
            }
            ExprKind::DictIndex(d, k) => {
                let Type::Dict(key, _) = *self.ty(d.ty) else { unreachable!() };
                let sum = self.u.fx.key_effects(key);
                let vals = self.seq(&[(d, Mode::Read), (k, Mode::Read), (value, Mode::Own)], After::default());
                let mut vals = self.protect(vals, &sum);
                if self.dead {
                    return;
                }
                let v = vals.pop().unwrap();
                self.put(d.ty, vals[0].x[0], &vals[1], v, self.u.fx.key_raises(key));
                self.release_all_holds(&vals);
            }
            _ => {
                let mut items = vec![];
                let shape = self.shape(place, &mut items);
                items.push((value, Mode::Own));
                let mut vals = self.seq(&items, After::default());
                if self.dead {
                    return;
                }
                let v = vals.pop().unwrap();
                // The value comes before the bounds check of the place. Storing to a global needs no check.
                let target = self.lvalue(&shape, &vals, false);
                let x = self.take(&v);
                let first = matches!(&place.kind, ExprKind::Field(base, i)
                    if matches!(base.kind, ExprKind::Local(l) if self.fresh.remove(&(l, *i))));
                match target {
                    _ if !rc || first => self.store_place(target, &lay, &x),
                    Place::Regs(..) => {
                        let old = self.load_place(target, &lay);
                        let x = if x.iter().any(|x| old.contains(x)) { self.o.copy(&x, &lay) } else { x };
                        self.o.release(&lay, &old, true);
                        self.store_place(target, &lay, &x);
                    }
                    Place::Mem(a, mem) => {
                        let old = self.o.load(&lay, a, mem);
                        self.o.store(&lay, a, &x, mem);
                        self.o.release(&lay, &old, true);
                    }
                }
                if let ExprKind::Global(g) = &place.kind {
                    if let Some(set) = self.u.globals[g.0 as usize].set {
                        self.o.b.store(Kind::U8, Addr::sym(Sym::Data(set), 0), Opnd::I(1), Mem::Global);
                    }
                }
                self.release_holds(&v.holds);
                self.release_all_holds(&vals);
            }
        }
    }

    fn home_place(&self, l: LocalId) -> Place {
        match self.info(l).home {
            Home::Slot(s) => Place::Mem(Addr::slot(s, 0), Mem::Slot),
            _ => Place::Regs(l, 0),
        }
    }

    /// Retains borrowed values that `sum` could release. Only needed where an operation keeps using its
    /// operands after it gave up another reference.
    fn protect(&mut self, vals: Vec<Val>, sum: &Sum) -> Vec<Val> {
        vals.into_iter()
            .map(|v| {
                if v.own == Own::Borrowed && !v.fixed && v.slots.iter().any(|t| sum.kills.contains(t.0 as usize)) {
                    let v = self.own(Val { movable: None, ..v });
                    self.read(v)
                } else {
                    v
                }
            })
            .collect()
    }

    fn op_assign(&mut self, place: &'a Expr, op: BinOp, value: &'a Expr, span: Span) {
        let ty = place.ty;
        let lay = self.layout(ty);
        let class = lay.leaves[0].kind.class();
        let loc = self.loc(span);
        let fl = self.flags(value);
        if let ExprKind::Local(l) = place.kind {
            if let Home::Regs(x) = self.info(l).home {
                let X::V(d) = x[0] else { unreachable!("a variable that is assigned has registers") };
                let mut old = d;
                if fl & WL != 0 {
                    old = self.o.b.v(class);
                    self.o.set(old, X::V(d));
                }
                let v = self.expr(value);
                let r = self.arith(op, ty, X::V(old), v.x[0], loc, Some(d));
                self.o.set(d, r);
                return self.release_holds(&v.holds);
            }
        }
        let mut items = vec![];
        let shape = self.shape(place, &mut items);
        let sum = if fl & W != 0 { self.u.fx.expr_sum(self.f, value) } else { Sum::default() };
        let mut vals = self.seq(&items, After { sum: Some(&sum), flags: fl, local: None });
        let pins = self.pins.len();
        vals.iter().for_each(|v| self.pins.extend(&v.uses));
        if fl & (W | WL) != 0 {
            // An index that the value changes must stay what it was.
            vals = vals.into_iter().map(|v| if v.regs == Regs::Mutable { self.copy(v) } else { v }).collect();
        }
        let mut target = self.lvalue(&shape, &vals, true);
        let old;
        let v;
        if fl & (W | WL) == 0 {
            // Nothing can move the element while the value is computed.
            v = self.expr(value);
            old = self.load_place(target, &lay)[0];
        } else {
            let x = self.load_place(target, &lay);
            old = if matches!(target, Place::Regs(..)) { self.o.copy(&x, &lay)[0] } else { x[0] };
            v = self.expr(value);
            if fl & W != 0 {
                target = self.lvalue(&shape, &vals, true);
            }
        }
        let r = self.arith(op, ty, old, v.x[0], loc, None);
        self.store_place(target, &lay, &[r]);
        self.release_holds(&v.holds);
        self.pins.truncate(pins);
        self.release_all_holds(&vals);
    }

    // ------------------------------------------------------- control flow

    /// A branch: everything in a block that ends with an error is out of the way of the rest.
    fn arm(&mut self, at: B, rare: bool, b: &'a [Stmt], end: B) {
        let cold = self.o.b.cold;
        self.o.b.cold |= rare;
        self.o.b.begin(at);
        self.dead = false;
        self.scope(b);
        if !self.dead {
            self.o.b.jump(end);
        }
        self.o.b.cold = cold;
    }

    fn arm_block(&mut self, rare: bool) -> B {
        if rare { self.o.b.cold_block() } else { self.o.b.block() }
    }

    fn if_stmt(&mut self, c: &'a Expr, a: &'a [Stmt], b: &'a [Stmt]) {
        let end = self.o.b.block();
        let (rare_a, rare_b) = (is_rare(a), is_rare(b));
        let yes = self.arm_block(rare_a);
        let no = if b.is_empty() { end } else { self.arm_block(rare_b) };
        self.cond(c, yes, no);
        if self.dead {
            return;
        }
        self.arm(yes, rare_a, a, end);
        let dead_a = self.dead;
        self.dead = false;
        if !b.is_empty() {
            self.arm(no, rare_b, b, end);
        }
        self.dead &= dead_a;
        if !self.dead {
            self.o.b.begin(end);
        }
    }

    fn loop_stmt(&mut self, cond: &'a Expr, body: &'a [Stmt], step: &'a [Stmt]) {
        let forever = matches!(cond.kind, ExprKind::Bool(true));
        let end = self.o.b.block();
        self.o.b.depth += 1;
        let (top, cont) = (self.o.b.block(), self.o.b.block());
        let test = if forever { top } else { self.o.b.block() };
        self.o.b.jump(test);
        // The condition is written first, like in the program, but comes last in the code.
        let n = self.o.b.order_len();
        if !forever {
            self.o.b.begin(test);
            self.cond(cond, top, end);
            if self.dead {
                self.o.b.depth -= 1;
                return;
            }
        }
        let blocks = self.o.b.take_order(n);
        self.ctxs.push(Ctx::Loop { brk: end, cont, live: self.live.len(), breaks: false, continues: false });
        self.o.b.begin(top);
        self.open();
        self.stmts(body);
        // The step may use the characters that the body declares before anything can jump there.
        let mut chars = self.take_chars();
        chars.retain(|c| {
            body.iter().map_while(|s| if let StmtKind::Let(l, _) = &s.kind { Some(*l) } else { None }).any(|l| l == c.local)
        });
        self.close();
        let Some(Ctx::Loop { breaks, continues, .. }) = self.ctxs.pop() else { unreachable!() };
        if !self.dead || continues {
            if !self.dead {
                self.o.b.jump(cont);
            }
            self.o.b.begin(cont);
            self.dead = false;
            if !step.is_empty() {
                let n = self.chars.len();
                self.chars.append(&mut chars);
                self.scope(step);
                self.chars.truncate(n);
            }
            if !self.dead {
                self.o.b.jump(test);
            }
        }
        self.o.b.put_order(blocks);
        self.o.b.depth -= 1;
        self.dead = forever && !breaks;
        if !self.dead {
            self.o.b.begin(end);
        }
    }

    fn for_range(&mut self, var: LocalId, start: &'a Expr, end: &'a Expr, step: i64, body: &'a [Stmt]) {
        let vals = self.seq(&[(start, Mode::Read), (end, Mode::Read)], After::default());
        if self.dead {
            return;
        }
        let first = vals[0].x[0];
        let last = self.copy(vals[1].clone()).x[0]; // evaluated once
        let after = self.o.b.block();
        let i = self.o.b.int();
        self.o.set(i, first);
        let up = step > 0;
        let more = if up { Cc::Lt } else { Cc::Gt };
        self.o.b.depth += 1;
        let (top, cont) = (self.o.b.block(), self.o.b.block());
        let begins = match (first, last) {
            (X::I(a), X::I(b)) => Some(if up { a < b } else { a > b }),
            _ => None,
        };
        match begins {
            Some(begins) => self.o.b.jump(if begins { top } else { after }),
            None => {
                let b = self.o.opnd(last);
                self.o.b.branch(Cmp::Int { cc: more, w: W::W64, a: i, b }, top, after);
            }
        }
        self.ctxs.push(Ctx::Loop { brk: after, cont, live: self.live.len(), breaks: false, continues: false });
        self.o.b.begin(top);
        self.open();
        let local = &self.f.locals[var.0 as usize];
        if local.boxed {
            self.new_cell(var, &[X::V(i)]);
        } else if local.mutated {
            let own = self.o.b.int();
            self.o.set(own, X::V(i));
            self.plain_variable(var, Xs::one(X::V(own)), Keeps::Plain);
        } else {
            self.plain_variable(var, Xs::one(X::V(i)), Keeps::Plain);
        }
        self.stmts(body);
        self.close();
        let Some(Ctx::Loop { continues, .. }) = self.ctxs.pop() else { unreachable!() };
        if !self.dead || continues {
            if !self.dead {
                self.o.b.jump(cont);
            }
            self.o.b.begin(cont);
            // The last step must not run over the end of the numbers.
            let far = match last {
                _ if step.unsigned_abs() == 1 => true,
                X::I(n) => n.checked_add(step).is_some(),
                _ => false,
            };
            if far {
                let by = self.o.opnd(X::I(step));
                self.o.b.inst(Inst::Bin { op: IntOp::Add, w: W::W64, d: i, a: i, b: by });
                let b = self.o.opnd(last);
                self.o.b.branch(Cmp::Int { cc: more, w: W::W64, a: i, b }, top, after);
            } else {
                let end = self.o.reg(last);
                let (a, b) = if up { (end, i) } else { (i, end) };
                let left = self.o.b.bin(IntOp::Sub, W::W64, a, Opnd::V(b));
                let by = self.o.opnd(X::I(step));
                let next = self.o.b.block();
                let size = self.o.opnd(X::I(step.unsigned_abs() as i64));
                self.o.b.branch(Cmp::Int { cc: Cc::A, w: W::W64, a: left, b: size }, next, after);
                self.o.b.begin(next);
                self.o.b.inst(Inst::Bin { op: IntOp::Add, w: W::W64, d: i, a: i, b: by });
                self.o.b.jump(top);
            }
        }
        self.o.b.depth -= 1;
        self.dead = false;
        self.o.b.begin(after);
    }

    fn return_stmt(&mut self, value: Option<&'a Expr>) {
        let Some(e) = value else {
            return self.exit(Exit::Return, None);
        };
        if let Some((l, made)) = self.unmade {
            if is_local(e, l) {
                let Home::Regs(x) = self.info(l).home else { unreachable!() };
                let a = self.o.at(x[0], made as i32);
                self.o.b.store(Kind::U8, a, Opnd::I(1), Mem::Field);
            }
        }
        self.returning = true;
        self.tail = true;
        let v = self.expr(e);
        self.tail = false;
        if self.dead {
            self.returning = false;
            return;
        }
        let v = self.own(v);
        self.returning = false;
        if e.ty == TypeTable::UNIT {
            return self.exit(Exit::Return, None);
        }
        let x = self.take(&v);
        self.release_holds(&v.holds);
        self.exit(Exit::Return, Some(x));
    }

    /// Leaves the blocks up to the target of `exit`, through every `finally` on the way.
    fn exit(&mut self, exit: Exit, value: Option<Xs>) {
        for i in (0..self.ctxs.len()).rev() {
            match &mut self.ctxs[i] {
                Ctx::Loop { brk, cont, live, breaks, continues } => {
                    let to = match exit {
                        Exit::Return => continue,
                        Exit::Break => {
                            *breaks = true;
                            *brk
                        }
                        Exit::Continue => {
                            *continues = true;
                            *cont
                        }
                    };
                    let live = *live;
                    self.release_down_to(live);
                    self.o.b.jump(to);
                    self.dead = true;
                    return;
                }
                Ctx::Finally { entry, how, result, live, exits } => {
                    if !exits.contains(&exit) {
                        exits.push(exit);
                    }
                    let (entry, how, live, result) = (*entry, *how, *live, result.clone());
                    self.release_down_to(live);
                    for (d, x) in result.iter().zip(value.iter().flat_map(|x| x.iter())) {
                        self.o.set(*d, *x);
                    }
                    self.o.set(how, X::I(exit as i64 + 1));
                    self.o.b.jump(entry);
                    self.dead = true;
                    return;
                }
            }
        }
        self.release_down_to(0);
        let value = value.unwrap_or_else(Xs::new);
        let rets = match self.result {
            Some(at) => {
                let l = self.layout(self.f.ret);
                self.o.store(&l, Addr::v(at, 0), &value, Mem::Any);
                vec![]
            }
            None => value.iter().map(|x| self.o.reg(*x)).collect(),
        };
        self.o.b.term(Term::Ret(rets));
        self.dead = true;
    }

    fn release_down_to(&mut self, base: usize) {
        for i in (base..self.live.len()).rev() {
            let what = self.live[i].what.clone();
            self.release(&what);
        }
    }

    // ------------------------------------------------------------- errors

    /// Takes the error that is being raised.
    fn take_error(&mut self, d: V) {
        self.o.b.inst(Inst::Load { d, k: Kind::I64, a: error(), mem: Mem::Global });
        self.o.b.store(Kind::I64, error(), Opnd::I(0), Mem::Global);
    }

    fn try_catch(&mut self, body: &'a [Stmt], catches: &'a [Catch]) {
        let handler = self.o.b.cold_block();
        self.handlers.push(Handler { block: handler, live: self.live.len(), used: false });
        self.scope(body);
        let used = self.handlers.pop().unwrap().used;
        if !used {
            return; // the body cannot raise
        }
        let end = self.o.b.block();
        let mut reached = !self.dead;
        if !self.dead {
            self.o.b.jump(end);
        }
        let cold = std::mem::replace(&mut self.o.b.cold, true);
        self.o.b.begin(handler);
        self.dead = false;
        self.open();
        let e = self.o.b.int();
        self.take_error(e);
        let error_class = self.u.p.error_class;
        let all = |c: &Catch| self.u.t.is_subclass(error_class, c.class);
        let cid = match catches.first() {
            Some(c) if all(c) => e,
            _ => self.o.b.load(Kind::U32, Addr::v(e, 4), Mem::Const),
        };
        let mut done = false;
        for c in catches {
            let all = self.u.t.is_subclass(error_class, c.class);
            let (here, next) = (self.o.b.block(), self.o.b.block());
            if all {
                self.o.b.jump(here);
            } else {
                let (lo, hi) = (self.u.t.cid[c.class.0 as usize], self.u.t.last[c.class.0 as usize]);
                let test = self.in_range(cid, lo, hi);
                self.o.b.branch(test, here, next);
            }
            self.o.b.begin(here);
            self.dead = false;
            self.open();
            match c.var {
                Some(l) if self.f.locals[l.0 as usize].boxed => self.new_cell(l, &[X::V(e)]),
                Some(l) => self.own_variable(l, Xs::one(X::V(e))),
                None => {
                    self.push(Held::Error(e));
                }
            }
            self.stmts(&c.body);
            self.close();
            if !self.dead {
                self.o.b.jump(end);
                reached = true;
            }
            if all {
                done = true;
                break;
            }
            self.o.b.begin(next);
        }
        if !done {
            self.dead = false;
            let pad = self.pad();
            self.o.b.store(Kind::I64, error(), Opnd::V(e), Mem::Global);
            self.o.b.jump(pad);
        }
        self.dead = true; // every branch jumped away
        self.close();
        self.o.b.cold = cold;
        self.dead = !reached;
        if reached {
            self.o.b.begin(end);
        }
    }

    /// One copy of the `finally` block; `how` remembers how it was entered and where to go on.
    fn try_finally(&mut self, body: &'a [Stmt], catches: &'a [Catch], finally: &'a [Stmt]) {
        let ret = self.f.ret;
        self.open();
        let (how, pending) = (self.o.b.int(), self.o.b.int());
        self.o.set(how, X::I(0));
        self.o.set(pending, X::I(0));
        let zeros = self.nothing(ret).x;
        let lay = self.layout(ret);
        let result: Vec<V> = self
            .o
            .copy(&zeros, &lay)
            .iter()
            .map(|x| if let X::V(v) = x { *v } else { unreachable!("copies are registers") })
            .collect();
        let entry = self.o.b.block();
        let live = self.live.len();
        self.ctxs.push(Ctx::Finally { entry, how, result: result.clone(), live, exits: vec![] });
        let handler = self.o.b.cold_block();
        self.handlers.push(Handler { block: handler, live, used: false });
        if catches.is_empty() {
            self.scope(body);
        } else {
            self.try_catch(body, catches);
        }
        let used = self.handlers.pop().unwrap().used;
        let Some(Ctx::Finally { exits, .. }) = self.ctxs.pop() else { unreachable!() };
        let normal = !self.dead;
        if normal {
            self.o.b.jump(entry);
        }
        if used {
            self.o.b.begin(handler);
            self.take_error(pending);
            self.o.b.jump(entry);
        }
        self.dead = !normal && !used && exits.is_empty();
        if !self.dead {
            self.o.b.begin(entry);
            // While the block runs, the pending error and result are ordinary owned values.
            let base = self.live.len();
            self.push(Held::Error(pending));
            if self.is_rc(ret) {
                let x = result.iter().map(|v| X::V(*v)).collect();
                self.push(Held::Value { ty: ret, x, null: true });
            }
            self.scope(finally);
            self.live.truncate(base);
        }
        if !self.dead {
            if used {
                let pad = self.pad();
                let raise = self.o.b.cold_block();
                let c = Cmp::Int { cc: Cc::Ne, w: W::W64, a: pending, b: Opnd::I(0) };
                self.o.b.inst(Inst::Exit { c, to: raise });
                let here = self.o.b.current();
                self.o.b.begin(raise);
                self.o.b.store(Kind::I64, error(), Opnd::V(pending), Mem::Global);
                self.o.b.jump(pad);
                self.o.b.resume(here);
            }
            for exit in &exits {
                let (here, next) = (self.o.b.block(), self.o.b.block());
                let c = Cmp::Int { cc: Cc::Eq, w: W::W32, a: how, b: Opnd::I(*exit as i32 + 1) };
                self.o.b.branch(c, here, next);
                self.o.b.begin(here);
                let value = (*exit == Exit::Return).then(|| result.iter().map(|v| X::V(*v)).collect());
                self.exit(*exit, value);
                self.o.b.begin(next);
                self.dead = false;
            }
            if !normal {
                self.o.b.term(Term::Never);
                self.dead = true;
            }
        }
        self.close();
    }
}

/// The error that is being raised, or null.
pub fn error() -> Addr {
    Addr::sym(Rt::wr_err.sym(), 0)
}

/// The byte does not belong to a character of ASCII.
pub fn is_wide(byte: V) -> Cmp {
    Cmp::Int { cc: Cc::Ae, w: W::W32, a: byte, b: Opnd::I(128) }
}

pub fn is_local(e: &Expr, l: LocalId) -> bool {
    matches!(e.kind, ExprKind::Local(x) if x == l)
}

/// The block ends with an error or with the end of the program.
fn is_rare(b: &[Stmt]) -> bool {
    match b.last().map(|s| &s.kind) {
        Some(StmtKind::Raise(_)) => true,
        Some(StmtKind::Expr(e)) => matches!(e.kind, ExprKind::Builtin(Builtin::Panic | Builtin::Exit, _)),
        Some(StmtKind::Block(b)) => is_rare(b),
        _ => false,
    }
}

/// Places that can be compared by what they are: a local, a global, or fields of them.
fn same_simple_place(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Local(x), ExprKind::Local(y)) => x == y,
        (ExprKind::Global(x), ExprKind::Global(y)) => x == y,
        (ExprKind::Field(x, i), ExprKind::Field(y, j)) => i == j && same_simple_place(x, y),
        _ => false,
    }
}

fn mentions(e: &Expr, l: LocalId) -> bool {
    let mut found = false;
    walk::each_expr(Node::Expr(e), &mut |e| {
        found |= match &e.kind {
            ExprKind::Local(x) => *x == l,
            ExprKind::Closure { captures, .. } => captures.contains(&l),
            _ => false,
        }
    });
    found
}

/// The statement assigns the local, or modifies it in place.
fn assigns(p: &Program, s: &Stmt, l: LocalId) -> bool {
    let mut found = false;
    let mut check = |s: &Stmt| {
        if let StmtKind::Assign(place, _) | StmtKind::OpAssign(place, _, _) | StmtKind::StrAppend(place, _) = &s.kind {
            found |= effects::root_local(place) == Some(l);
        }
    };
    check(s);
    walk::stmt_children(s, &mut |n| walk::each_stmt(n, &mut check));
    walk::stmt_children(s, &mut |n| {
        walk::each_expr(n, &mut |e| {
            if let ExprKind::Call(f, args) = &e.kind {
                let changes = p.funcs[f.0 as usize].self_inout;
                found |= changes && args.first().is_some_and(|a| effects::root_local(a) == Some(l));
            }
        })
    });
    found
}
