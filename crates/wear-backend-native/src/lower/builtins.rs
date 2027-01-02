//! Operations of the runtime, printing and building texts.

use super::data::{address, TEXT};
use super::expr::Test;
use super::func::{After, Held, Lower, Mode};
use super::place::Place;
use super::stmt::is_wide;
use super::val::{Own, Val, Xs, X};
use crate::layout::Count;
use crate::mir::*;
use crate::rt::Rt;
use wear_backend_c::effects::{self, Sum, W, WL};
use wear_ir::*;

/// One piece of text that is written or appended without building a string first.
enum Piece {
    Text(String),
    /// Index into the evaluated operands.
    Value(usize),
}

/// Sizes of the buffers for numbers.
const INT_BUF: u32 = 24;
const FLOAT_BUF: u32 = 40;
/// `wr_part`: pointer, bytes, characters
const PART: u32 = 24;

/// Takes `StrConcat` and number formatting apart.
fn flatten<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    match &e.kind {
        ExprKind::Builtin(Builtin::StrConcat, args) => args.iter().for_each(|a| flatten(a, out)),
        ExprKind::Builtin(Builtin::IntToStr | Builtin::FloatToStr | Builtin::BoolToStr, args) => out.push(&args[0]),
        _ => out.push(e),
    }
}

/// The number of the only character, if it is one of ASCII.
fn ascii(s: &str) -> Option<u8> {
    match s.as_bytes() {
        [c] if *c < 128 => Some(*c),
        _ => None,
    }
}

/// Text of a constant, exactly as it would be printed. Floats are left to the runtime.
fn constant_text(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Str(s) => Some(s.to_string()),
        ExprKind::Int(n) => Some(n.to_string()),
        ExprKind::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

impl<'a> Lower<'a> {
    // -------------------------------------------------------------- texts

    fn pieces(&mut self, exprs: &[&'a Expr], after: After) -> (Vec<Piece>, Vec<Val>) {
        let mut pieces: Vec<Piece> = vec![];
        let mut items = vec![];
        for e in exprs {
            match constant_text(e) {
                Some(s) => match pieces.last_mut() {
                    Some(Piece::Text(t)) => t.push_str(&s),
                    _ => pieces.push(Piece::Text(s)),
                },
                None => {
                    pieces.push(Piece::Value(items.len()));
                    items.push((*e, Mode::Read));
                }
            }
        }
        pieces.retain(|p| !matches!(p, Piece::Text(t) if t.is_empty()));
        let vals = self.seq(&items, after);
        (pieces, vals)
    }

    fn c_text(&mut self, s: &str) -> X {
        X::I(address(self.u.data.borrow_mut().c_text(s)))
    }

    /// Address of the bytes of a text.
    fn bytes(&mut self, s: X) -> X {
        match s {
            X::I(n) => X::I(n + TEXT as i64),
            s => {
                let a = self.o.at(s, TEXT as i32);
                X::V(self.o.b.lea(a))
            }
        }
    }

    /// Number of bytes (`at` 8) or characters (`at` 16) of a text.
    fn length(&mut self, s: X, at: i32) -> X {
        let a = self.o.at(s, at);
        X::V(self.o.b.load(Kind::I64, a, Mem::Const))
    }

    /// `true` or `false` as bytes and length.
    fn bool_text(&mut self, b: X) -> (X, X) {
        let (yes, no) = (self.c_text("true"), self.c_text("false"));
        let mut pick = |yes: X, no: X| match b {
            X::I(n) => if n != 0 { yes } else { no },
            b => {
                let a = self.o.reg(b);
                let (yes, no) = (self.o.reg(yes), self.o.reg(no));
                let d = self.o.b.int();
                let c = Cmp::Int { cc: Cc::Ne, w: W::W32, a, b: Opnd::I(0) };
                self.o.b.inst(Inst::Select { d, c, a: yes, b: no });
                X::V(d)
            }
        };
        (pick(yes, no), pick(X::I(4), X::I(5)))
    }

    pub fn print(&mut self, parts: &'a [Expr], fd: i64) {
        let mut exprs = vec![];
        parts.iter().for_each(|p| flatten(p, &mut exprs));
        let (pieces, vals) = self.pieces(&exprs, After::default());
        if self.dead {
            return;
        }
        for piece in &pieces {
            let (f, x, len) = match piece {
                Piece::Text(s) => (Rt::wr_write, self.c_text(s), Some(X::I(s.len() as i64))),
                Piece::Value(i) => {
                    let (ty, x) = (vals[*i].ty, vals[*i].x[0]);
                    match self.ty(ty) {
                        Type::Str => (Rt::wr_write, self.bytes(x), Some(self.length(x, 8))),
                        Type::Bool => {
                            let (p, n) = self.bool_text(x);
                            (Rt::wr_write, p, Some(n))
                        }
                        Type::Int(IntKind::U64) => (Rt::wr_write_u64, x, None),
                        Type::Int(_) => (Rt::wr_write_i64, x, None),
                        Type::Float(FloatKind::F32) => (Rt::wr_write_f32, x, None),
                        Type::Float(_) => (Rt::wr_write_f64, x, None),
                        other => unreachable!("print of {other:?}"),
                    }
                }
            };
            let mut args = vec![Arg::Int(fd), self.o.arg(x)];
            args.extend(len.map(|n| self.o.arg(n)));
            self.o.b.call_unit(f.sym(), args);
        }
        self.release_all_holds(&vals);
    }

    /// Formats a number into a buffer. Gives the bytes and how many there are.
    fn format_number(&mut self, v: &Val) -> (X, X) {
        let (size, f) = match self.ty(v.ty) {
            Type::Bool => return self.bool_text(v.x[0]),
            Type::Int(IntKind::U64) => (INT_BUF, Rt::wr_fmt_u64),
            Type::Int(_) => (INT_BUF, Rt::wr_fmt_i64),
            Type::Float(FloatKind::F32) => (FLOAT_BUF, Rt::wr_fmt_f32),
            _ => (FLOAT_BUF, Rt::wr_fmt_f64),
        };
        let buf = Addr::slot(self.o.b.temp_slot(size), 0);
        let args = vec![Arg::Lea(buf), self.o.arg(v.x[0])];
        let n = self.o.b.call_int(f.sym(), args);
        let n = self.o.extend(Kind::I32, n);
        (X::V(self.o.b.lea(buf)), X::V(n))
    }

    fn concat(&mut self, e: &'a Expr) -> Val {
        let mut exprs = vec![];
        flatten(e, &mut exprs);
        let (pieces, vals) = self.pieces(&exprs, After::default());
        let p = match &pieces[..] {
            [] => return Val::fixed(e.ty, self.text("")),
            [Piece::Text(s)] => return Val::fixed(e.ty, self.text(s)),
            [Piece::Value(0), Piece::Value(1)] if vals.iter().all(|v| v.ty == TypeTable::STR) => {
                let args = self.o.args(&[vals[0].x[0], vals[1].x[0]]);
                self.o.b.call_int(Rt::wr_str_concat2.sym(), args)
            }
            _ => {
                let parts = self.o.b.temp_slot(PART * pieces.len() as u32);
                for (i, p) in pieces.iter().enumerate() {
                    let (bytes, len, cps) = match p {
                        Piece::Text(s) => {
                            (self.c_text(s), X::I(s.len() as i64), X::I(s.chars().count() as i64))
                        }
                        Piece::Value(i) if vals[*i].ty == TypeTable::STR => {
                            let s = vals[*i].x[0];
                            (self.bytes(s), self.length(s, 8), self.length(s, 16))
                        }
                        Piece::Value(i) => {
                            let (p, n) = self.format_number(&vals[*i]);
                            (p, n, n)
                        }
                    };
                    let at = Addr::slot(parts, i as i32 * PART as i32);
                    self.o.store_x(Kind::I64, at, bytes, Mem::Slot);
                    self.o.store_x(Kind::I64, at.plus(8), len, Mem::Slot);
                    self.o.store_x(Kind::I64, at.plus(16), cps, Mem::Slot);
                }
                let args = vec![Arg::Int(pieces.len() as i64), Arg::Lea(Addr::slot(parts, 0))];
                self.o.b.call_int(Rt::wr_concat_parts.sym(), args)
            }
        };
        self.release_all_holds(&vals);
        Val::new(e.ty, Xs::one(X::V(p)), Own::Owned)
    }

    pub fn str_append(&mut self, place: &'a Expr, value: &'a Expr) {
        let mut parts = vec![];
        flatten(value, &mut parts);
        self.append(place, &parts);
    }

    pub fn append(&mut self, place: &'a Expr, parts: &[&'a Expr]) {
        let private = effects::is_private(self.u.t, self.f, place);
        let fl = parts.iter().fold(0, |f, p| f | self.flags(p));
        if fl & if private { WL } else { W } != 0 {
            self.append_after_effects(place, parts, fl);
        } else {
            self.append_parts(place, parts);
        }
    }

    /// `place += parts`, where computing the parts does not modify the place.
    fn append_parts(&mut self, place: &'a Expr, parts: &[&'a Expr]) {
        let mut items = vec![];
        let shape = self.shape(place, &mut items);
        let flags = parts.iter().fold(0, |f, p| f | self.flags(p));
        let subs = self.seq(&items, After { flags, ..After::default() });
        let pins = self.pins.len();
        for v in &subs {
            self.pins.extend(&v.uses);
        }
        // A single piece may be the place itself, the runtime handles that. With more pieces the first
        // append would change the later ones, unless they hold a reference of their own.
        let mut kills = Sum::default();
        kills.kills.insert(TypeTable::STR.0 as usize);
        let local = effects::root_local(place);
        self.pins.extend(local);
        let after = if parts.len() > 1 { After { sum: Some(&kills), flags: 0, local } } else { After::default() };
        // `s += chr(n)`: the character does not have to become a string first.
        let char = match parts {
            [Expr { kind: ExprKind::Builtin(Builtin::StrChr, args), span, .. }] => Some((&args[0], *span)),
            _ => None,
        };
        let (pieces, vals) = match char {
            Some((code, _)) => (vec![], self.seq(&[(code, Mode::Read)], after)),
            None => self.pieces(parts, after),
        };
        self.pins.truncate(pins);
        if self.dead {
            return;
        }
        let target = self.lvalue(&shape, &subs, true);
        let text = self.text_register(target);
        match char {
            Some((_, at)) => {
                let args = vec![Arg::V(text), self.o.arg(vals[0].x[0]), Arg::Int(self.loc(at) as i64)];
                self.o.b.call(Callee::Sym(Rt::wr_str_plus_chr.sym()), args, vec![text], false);
            }
            None => self.append_pieces(text, parts, &pieces, &vals),
        }
        self.store_text(target, text);
        self.release_all_holds(&vals);
        self.release_all_holds(&subs);
    }

    /// The text in a place, in a register that the appending functions can change.
    fn text_register(&mut self, target: Place) -> V {
        let l = self.layout(TypeTable::STR);
        match self.load_place(target, &l)[0] {
            X::V(v) => v,
            _ => unreachable!("a variable that is assigned has registers"),
        }
    }

    fn store_text(&mut self, target: Place, text: V) {
        if let Place::Mem(a, mem) = target {
            self.o.b.store(Kind::I64, a, Opnd::V(text), mem);
        }
    }

    fn append_pieces(&mut self, text: V, parts: &[&'a Expr], pieces: &[Piece], vals: &[Val]) {
        // The expressions of the values, to find characters of a loop.
        let exprs: Vec<&Expr> = parts.iter().copied().filter(|e| constant_text(e).is_none()).collect();
        for piece in pieces {
            let (f, args) = match piece {
                Piece::Text(s) => (
                    Rt::wr_str_plus_part,
                    vec![self.c_text(s), X::I(s.len() as i64), X::I(s.chars().count() as i64)],
                ),
                Piece::Value(i) if vals[*i].ty == TypeTable::STR => {
                    let v = vals[*i].x[0];
                    match self.char_byte(exprs[*i]) {
                        Some(b) => (Rt::wr_str_plus_char, vec![X::V(b), v]),
                        None => (Rt::wr_str_plus, vec![v]),
                    }
                }
                Piece::Value(i) => {
                    let (bytes, len) = self.format_number(&vals[*i]);
                    (Rt::wr_str_plus_part, vec![bytes, len, len])
                }
            };
            let mut list = vec![Arg::V(text)];
            list.extend(self.o.args(&args));
            self.o.b.call(Callee::Sym(f.sym()), list, vec![text], false);
        }
    }

    /// The parts may change the place, but the text in front is the one from before.
    fn append_after_effects(&mut self, place: &'a Expr, parts: &[&'a Expr], flags: u8) {
        let mut items = vec![];
        let shape = self.shape(place, &mut items);
        let mut sum = Sum::default();
        for p in parts {
            sum.union(&self.u.fx.expr_sum(self.f, p));
        }
        let subs = self.seq(&items, After { sum: Some(&sum), flags, local: None });
        let pins = self.pins.len();
        for v in &subs {
            self.pins.extend(&v.uses);
        }
        let l = self.layout(TypeTable::STR);
        let target = self.lvalue(&shape, &subs, true);
        let old = self.load_place(target, &l);
        let old = self.o.copy(&old, &l);
        self.o.retain(&l, &old);
        let uid = self.push(Held::Value { ty: TypeTable::STR, x: old.clone(), null: false });
        // The place lets go of its text before the parts are appended, so they need references of their own.
        let mut kills = Sum::default();
        kills.kills.insert(TypeTable::STR.0 as usize);
        let local = effects::root_local(place);
        self.pins.extend(local);
        let (pieces, vals) = self.pieces(parts, After { sum: Some(&kills), flags: 0, local });
        self.pins.truncate(pins);
        if self.dead {
            return self.forget(uid);
        }
        let target = self.lvalue(&shape, &subs, true);
        self.forget(uid);
        // Nobody could change the old text meanwhile, so if it is still there the next append can happen in place.
        let now = self.load_place(target, &l);
        self.o.release(&l, &now, true);
        let X::V(text) = old[0] else { unreachable!("copies are registers") };
        self.append_pieces(text, parts, &pieces, &vals);
        self.store_place(target, &l, &[X::V(text)]);
        self.release_all_holds(&vals);
        self.release_all_holds(&subs);
    }

    /// The literal and the other operand of a comparison with a text that is known.
    fn with_literal<'e>(a: &'e Expr, b: &'e Expr) -> Option<(&'e str, &'e Expr)> {
        match (&a.kind, &b.kind) {
            (_, ExprKind::Str(s)) => Some((s, a)),
            (ExprKind::Str(s), _) => Some((s, b)),
            _ => None,
        }
    }

    /// `a == b` in a condition. Goes to `no` as soon as a difference is found and gives the last comparison.
    pub fn str_eq_test(&mut self, a: &'a Expr, b: &'a Expr, no: B) -> Option<Test> {
        let (text, other) = Self::with_literal(a, b)?;
        let v = self.expr(other);
        let v = self.read(v);
        if let (Some(b), Some(c)) = (self.char_byte(other), ascii(text)) {
            let c = Cmp::Int { cc: Cc::Eq, w: W::W32, a: b, b: Opnd::I(c as i32) };
            self.release_holds(&v.holds);
            return Some(Test::Cmp(c));
        }
        if v.holds.is_empty() && text.len() <= 16 {
            return Some(Test::Cmp(self.str_is(v.x[0], text, no)));
        }
        let args = vec![self.o.arg(v.x[0]), Arg::Int(address(self.u.data.borrow_mut().text(text)))];
        let r = self.c_call(Rt::wr_str_eq.sym(), args, TypeTable::BOOL);
        self.release_holds(&v.holds);
        Some(self.test_value(r.x[0]))
    }

    /// Compares a text with a short one: its length, then its bytes, which are followed by NUL.
    fn str_is(&mut self, s: X, text: &str, no: B) -> Cmp {
        let n = text.len();
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        let at = |from: usize, size: usize| {
            let mut n = [0; 8];
            n[..size].copy_from_slice(&bytes[from..from + size]);
            i64::from_le_bytes(n)
        };
        let s = self.o.reg(s);
        let mut c =
            Cmp::Mem { cc: Cc::Eq, k: Kind::I64, a: Addr::v(s, 8), b: Opnd::I(n as i32), mem: Mem::Const };
        let tests: Vec<(usize, usize)> = match n {
            0 => vec![],
            1 => vec![(0, 1)],
            2 => vec![(0, 2)],
            3 | 4 => vec![(0, 4)],
            5 | 6 => vec![(0, 4), (n - 3, 4)],
            7 | 8 => vec![(0, 8)],
            _ => vec![(0, 8), (n - 7, 8)],
        };
        for (from, size) in tests {
            let next = self.o.b.block();
            self.o.b.branch(c, next, no);
            self.o.b.begin(next);
            let a = Addr::v(s, TEXT as i32 + from as i32);
            let value = at(from, size);
            c = match size {
                1 => Cmp::Mem { cc: Cc::Eq, k: Kind::U8, a, b: Opnd::I(value as i32), mem: Mem::Const },
                2 => {
                    let v = self.o.b.load(Kind::U16, a, Mem::Const);
                    Cmp::Int { cc: Cc::Eq, w: W::W32, a: v, b: Opnd::I(value as i32) }
                }
                4 => Cmp::Mem { cc: Cc::Eq, k: Kind::I32, a, b: Opnd::I(value as i32), mem: Mem::Const },
                _ => {
                    let b = self.o.opnd(X::I(value));
                    Cmp::Mem { cc: Cc::Eq, k: Kind::I64, a, b, mem: Mem::Const }
                }
            };
        }
        c
    }

    fn str_eq(&mut self, e: &'a Expr, a: &'a Expr, b: &'a Expr) -> Val {
        if Self::with_literal(a, b).is_none() {
            let vals = self.reads2(a, b);
            return self.runtime(Rt::wr_str_eq.sym(), e.ty, &vals, &[]);
        }
        let (r, no) = (self.o.b.int(), self.o.b.block());
        self.o.set(r, X::I(0));
        let x = match self.str_eq_test(a, b, no) {
            Some(Test::Cmp(c)) => self.set(c),
            Some(Test::Const(c)) => X::I(c as i64),
            None => unreachable!("one of them is a literal"),
        };
        self.o.set(r, x);
        self.o.b.jump(no);
        self.o.b.begin(no);
        Val::plain(e.ty, X::V(r))
    }

    /// `"a" <= ch`: the first byte decides, because the bytes of all other characters are above those of ASCII.
    fn char_cmp(&mut self, e: &'a Expr, a: &'a Expr, b: &'a Expr) -> Option<Val> {
        let (x, c, turned) = match (&a.kind, &b.kind) {
            (ExprKind::Local(_), ExprKind::Str(s)) => (a, ascii(s)?, false),
            (ExprKind::Str(s), ExprKind::Local(_)) => (b, ascii(s)?, true),
            _ => return None,
        };
        let byte = self.char_byte(x)?;
        let d = if turned {
            let c = self.o.reg(X::I(c as i64));
            self.o.b.bin(IntOp::Sub, W::W64, c, Opnd::V(byte))
        } else {
            self.o.b.bin(IntOp::Sub, W::W64, byte, Opnd::I(c as i32))
        };
        Some(Val::plain(e.ty, X::V(d)))
    }

    // ------------------------------------------------------------ everything

    /// A call to a runtime function with plain operands.
    fn simple(&mut self, e: &'a Expr, f: Rt, args: &'a [Expr], extra: &[Arg]) -> Val {
        let vals = self.reads(args);
        self.runtime(f.sym(), e.ty, &vals, extra)
    }

    /// Result of an operation on a list in place.
    fn done(&mut self, e: &Expr, vals: &[Val]) -> Val {
        self.release_all_holds(vals);
        Val::new(e.ty, Xs::new(), Own::None)
    }

    /// `d = quick`, unless the character is none of ASCII: then a function of the runtime finds out.
    fn by_first_byte(&mut self, byte: V, quick: V, f: Rt, args: &[X], loc: Option<u32>) -> X {
        let d = self.o.b.int();
        self.o.set(d, X::V(quick));
        let (wide, next) = (self.o.b.cold_block(), self.o.b.block());
        self.o.b.inst(Inst::Exit { c: is_wide(byte), to: wide });
        self.o.b.jump(next);
        self.o.b.begin(wide);
        let mut args = self.o.args(args);
        args.extend(loc.map(|l| Arg::Int(l as i64)));
        self.o.b.call(Callee::Sym(f.sym()), args, vec![d], true);
        self.o.b.jump(next);
        self.o.b.begin(next);
        X::V(d)
    }

    pub fn builtin(&mut self, e: &'a Expr, b: Builtin, args: &'a [Expr]) -> Val {
        use Builtin::*;
        let ty = e.ty;
        let loc = self.loc(e.span);
        let at = Arg::Int(loc as i64);
        if matches!(b, SameFn | HashFn | FnName | FnIsClass | FnId | FnOf) {
            self.u.fn_info.set(true);
        }
        let f = match b {
            StrLen | ListLen | DictLen | SetLen => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                let (off, mem) = if b == StrLen { (16, Mem::Const) } else { (8, Mem::Head) };
                let a = self.o.at(v.x[0], off);
                let n = self.o.b.load(Kind::I64, a, mem);
                self.release_holds(&v.holds);
                return Val::plain(ty, X::V(n));
            }
            StrConcat => return self.concat(e),
            StrEq => return self.str_eq(e, &args[0], &args[1]),
            StrCmp => {
                if let Some(v) = self.char_cmp(e, &args[0], &args[1]) {
                    return v;
                }
                Rt::wr_str_cmp
            }
            StrOrd => {
                if let Some(byte) = self.char_byte(&args[0]) {
                    let v = self.expr(&args[0]);
                    let x = self.by_first_byte(byte, byte, Rt::wr_str_ord, &[v.x[0]], Some(loc));
                    return Val::plain(ty, x);
                }
                return self.simple(e, Rt::wr_str_ord, args, &[at]);
            }
            StrOffNext => {
                let vals = self.reads(args);
                let (s, i) = (vals[0].x[0], vals[1].x[0]);
                let Some(byte) = self.chars.iter().rfind(|c| c.at == Some((s, i))).map(|c| c.byte) else {
                    return self.runtime(Rt::wr_str_off_next.sym(), ty, &vals, &[]);
                };
                let i = self.o.reg(i);
                let next = self.o.b.bin(IntOp::Add, W::W64, i, Opnd::I(1));
                let x = self.by_first_byte(byte, next, Rt::wr_str_off_next, &[s, X::V(i)], None);
                self.release_all_holds(&vals);
                return Val::plain(ty, x);
            }
            StrOffEnd => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                let n = self.length(v.x[0], 8);
                self.release_holds(&v.holds);
                return Val::plain(ty, n);
            }
            StrIndex => return self.simple(e, Rt::wr_str_index, args, &[at]),
            StrChr => return self.simple(e, Rt::wr_str_chr, args, &[at]),
            StrSlice => Rt::wr_str_slice,
            StrFind => Rt::wr_str_find,
            StrRFind => Rt::wr_str_rfind,
            StrReplace => Rt::wr_str_replace,
            StrSplit => return self.simple(e, Rt::wrk_split, args, &[at]),
            StrSplitWs => Rt::wrk_split_ws,
            StrJoin => Rt::wrk_join,
            StrUpper => Rt::wr_str_upper,
            StrLower => Rt::wr_str_lower,
            StrStrip => Rt::wr_str_strip,
            StrStartsWith => Rt::wr_str_starts_with,
            StrEndsWith => Rt::wr_str_ends_with,
            StrRepeat => Rt::wr_str_repeat,
            StrOffChar => Rt::wr_str_off_char,
            StrParseInt | StrParseFloat => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                let out = Addr::slot(self.o.b.temp_slot(8), 0);
                self.o.b.store(Kind::I64, out, Opnd::I(0), Mem::Slot);
                let (f, k) = if b == StrParseInt { (Rt::wr_parse_int, Kind::I64) } else { (Rt::wr_parse_float, Kind::F64) };
                let list = vec![self.o.arg(v.x[0]), Arg::Lea(out)];
                let has = self.c_call(f.sym(), list, TypeTable::BOOL).x[0];
                let n = X::V(self.o.b.load(k, out, Mem::Slot));
                self.release_holds(&v.holds);
                return Val::new(ty, [has, n].into_iter().collect(), Own::None);
            }
            IntToStr => match self.ty(args[0].ty) {
                Type::Int(IntKind::U64) => Rt::wr_u64_to_str,
                _ => Rt::wr_i64_to_str,
            },
            FloatToStr => match self.ty(args[0].ty) {
                Type::Float(FloatKind::F32) => Rt::wr_f32_to_str,
                _ => Rt::wr_f64_to_str,
            },
            FloatToFixed => return self.floats(e, Rt::wr_f64_to_fixed, args),
            BoolToStr => {
                let v = self.expr(&args[0]);
                let (yes, no) = (self.text("true"), self.text("false"));
                let c = match self.test_value(v.x[0]) {
                    Test::Const(c) => return Val::fixed(ty, if c { yes } else { no }),
                    Test::Cmp(c) => c,
                };
                let (yes, no, d) = (self.o.reg(yes), self.o.reg(no), self.o.b.int());
                self.o.b.inst(Inst::Select { d, c, a: yes, b: no });
                return Val::fixed(ty, X::V(d));
            }

            ListPush => return self.push_element(e, &args[0], &args[1]),
            ListInsert => {
                let items = [(&args[0], Mode::Read), (&args[1], Mode::Read), (&args[2], Mode::Own)];
                let vals = self.seq(&items, After::default());
                let l = self.layout(args[2].ty);
                let mut list = self.o.args(&[vals[0].x[0], vals[1].x[0]]);
                list.push(Arg::Int(l.size as i64));
                let gap = self.o.b.call_int(Rt::wrk_list_insert.sym(), list);
                let x = self.take(&vals[2]);
                self.o.store(&l, Addr::v(gap, 0), &x, Mem::Elem);
                return self.done(e, &vals);
            }
            ListPop => {
                let vals = self.reads(args);
                let l = self.layout(ty);
                let p = self.o.reg(vals[0].x[0]);
                let n = self.o.b.load(Kind::I64, Addr::v(p, 8), Mem::Head);
                self.check(Cmp::Int { cc: Cc::Eq, w: W::W64, a: n, b: Opnd::I(0) }, "pop from empty list", loc);
                let n = self.o.b.bin(IntOp::Sub, W::W64, n, Opnd::I(1));
                let data = self.o.b.load(Kind::I64, Addr::v(p, 24), Mem::Head);
                let a = self.scaled(data, X::V(n), l.size);
                let x = self.o.load(&l, a, Mem::Elem);
                self.o.b.store(Kind::I64, Addr::v(p, 8), Opnd::V(n), Mem::Head);
                self.release_all_holds(&vals);
                return Val::new(ty, x, if self.is_rc(ty) { Own::Owned } else { Own::None });
            }
            ListRemoveAt => {
                let vals = self.reads(args);
                let l = self.layout(ty);
                let p = self.o.reg(vals[0].x[0]);
                let i = self.check_index(p, vals[1].x[0], loc);
                let data = self.o.b.load(Kind::I64, Addr::v(p, 24), Mem::Head);
                let a = self.scaled(data, i, l.size);
                let x = self.o.load(&l, a, Mem::Elem);
                let list = vec![Arg::V(p), self.o.arg(i), Arg::Int(l.size as i64)];
                self.o.b.call_unit(Rt::wrk_list_cut.sym(), list);
                self.release_all_holds(&vals);
                return Val::new(ty, x, if self.is_rc(ty) { Own::Owned } else { Own::None });
            }
            ListClear => {
                let Type::List(elem) = *self.ty(args[0].ty) else { unreachable!() };
                if self.is_rc(elem) {
                    return self.simple(e, Rt::wrk_list_clear, args, &[self.elem_arg(args[0].ty)]);
                }
                let vals = self.reads(args);
                let a = self.o.at(vals[0].x[0], 8);
                self.o.b.store(Kind::I64, a, Opnd::I(0), Mem::Head);
                return self.done(e, &vals);
            }
            ListSlice => return self.simple(e, Rt::wrk_list_slice, args, &[self.elem_arg(ty)]),
            ListConcat => return self.simple(e, Rt::wrk_list_concat, args, &[self.elem_arg(ty)]),
            ListRepeat => return self.simple(e, Rt::wrk_list_repeat, args, &[self.elem_arg(ty)]),
            ListCopy => return self.simple(e, Rt::wrk_list_copy, args, &[self.elem_arg(ty)]),
            ListExtend => return self.simple(e, Rt::wrk_list_extend, args, &[self.elem_arg(args[0].ty)]),
            ListReverse | ListReserve => {
                let size = self.elem_size(args[0].ty);
                let f = if b == ListReverse { Rt::wrk_list_reverse } else { Rt::wrk_list_reserve };
                return self.simple(e, f, args, &[Arg::Int(size as i64)]);
            }
            ListSwap => return self.swap(e, args),

            DictGet => return self.dict_get(e, args),
            DictHas | DictRemove | SetAdd | SetHas | SetRemove => return self.table_op(e, b, args),
            DictClear | SetClear => return self.simple(e, Rt::wrk_table_clear, args, &[self.entry_arg(args[0].ty)]),
            DictCopy | SetCopy => return self.simple(e, Rt::wrk_table_copy, args, &[self.entry_arg(ty)]),
            DictNext | SetNext => return self.simple(e, Rt::wrk_table_next, args, &[self.entry_arg(args[0].ty)]),
            DictKeyAt | DictValueAt | SetAt => unreachable!("read from memory"),

            RefEq => {
                let x = match self.ref_eq(args) {
                    Test::Const(c) => X::I(c as i64),
                    Test::Cmp(c) => self.set(c),
                };
                return Val::plain(ty, x);
            }
            SameFn => Rt::wrk_fn_same,
            FnName => {
                let v = self.simple(e, Rt::wrk_fn_name, args, &[]);
                return Val { own: Own::Borrowed, fixed: true, ..v };
            }
            FnIsClass => Rt::wrk_fn_is_class,
            FnId => Rt::wrk_fn_id,
            FnOf => Rt::wrk_fn_of,
            RefShared => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                // Every object starts with its number of references.
                let a = self.o.at(v.x[0], 0);
                let mut x = self.set(Cmp::Mem { cc: Cc::Ne, k: Kind::U32, a, b: Opnd::I(1), mem: Mem::Any });
                if matches!(self.ty(args[0].ty), Type::Class(c) if self.u.t.weak[c.0 as usize]) {
                    let weak =
                        self.set(Cmp::Mem { cc: Cc::Ne, k: Kind::I64, a: a.plus(8), b: Opnd::I(0), mem: Mem::Any });
                    let (a, b) = (self.o.reg(x), self.o.opnd(weak));
                    x = X::V(self.o.b.bin(IntOp::Or, W::W32, a, b));
                }
                self.release_holds(&v.holds);
                return Val::plain(ty, x);
            }
            WeakNew => Rt::wr_weak_new,
            WeakGet => Rt::wr_weak_get,
            ClassName => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                let a = self.o.at(v.x[0], 4);
                let cid = self.o.b.load(Kind::U32, a, Mem::Const);
                let names = Base::Sym(Sym::Data(self.u.class_names()));
                let a = Addr { base: names, index: Some((cid, 8)), disp: 0 };
                let name = self.o.b.load(Kind::I64, a, Mem::Const);
                self.release_holds(&v.holds);
                return Val::fixed(ty, X::V(name));
            }

            HashInt | HashRef => Rt::wr_hash_i64,
            HashFloat => return self.floats(e, Rt::wr_hash_f64, args),
            HashStr => {
                let vals = self.reads(args);
                let list = vec![self.o.arg(vals[0].x[0])];
                let h = self.o.b.call_int(Rt::wr_str_hash.sym(), list);
                let h = self.o.extend(Kind::U32, h);
                self.release_all_holds(&vals);
                return Val::plain(ty, X::V(h));
            }
            HashFn => Rt::wrk_fn_hash,
            RefId => {
                let vals = self.reads(args);
                // Registers of a variable become 0 when its object is moved away, the number stays.
                let a = self.o.reg(vals[0].x[0]);
                let d = self.o.b.int();
                self.o.b.inst(Inst::Mov { d, s: a });
                self.release_all_holds(&vals);
                return Val::plain(ty, X::V(d));
            }
            HashCombine => Rt::wr_hash_combine,

            Abs if matches!(self.ty(args[0].ty), Type::Int(_)) => return self.int_abs(e, &args[0]),
            Sqrt | Floor | Ceil | Trunc | RoundEven | Abs => {
                let op = match b {
                    Sqrt => FloatFn::Sqrt,
                    Floor => FloatFn::Floor,
                    Ceil => FloatFn::Ceil,
                    Trunc => FloatFn::Trunc,
                    RoundEven => FloatFn::Round,
                    _ => FloatFn::Abs,
                };
                let v = self.expr(&args[0]);
                let x = self.cast(args[0].ty, ty, v.x[0]);
                let a = self.o.reg(x);
                let d = self.o.b.float();
                let w = super::emit::float_width(self.leaf_kind(ty));
                self.o.b.inst(Inst::FloatFn { op, w, d, a });
                return Val::plain(ty, X::V(d));
            }
            Sin => return self.floats(e, Rt::wr_sin, args),
            Cos => return self.floats(e, Rt::wr_cos, args),
            Tan => return self.floats(e, Rt::wr_tan, args),
            Asin => return self.floats(e, Rt::wr_asin, args),
            Acos => return self.floats(e, Rt::wr_acos, args),
            Atan => return self.floats(e, Rt::wr_atan, args),
            Atan2 => return self.floats(e, Rt::wr_atan2, args),
            Sinh => return self.floats(e, Rt::wr_sinh, args),
            Cosh => return self.floats(e, Rt::wr_cosh, args),
            Tanh => return self.floats(e, Rt::wr_tanh, args),
            Exp => return self.floats(e, Rt::wr_exp, args),
            Log => return self.floats(e, Rt::wr_log, args),
            Log2 => return self.floats(e, Rt::wr_log2, args),
            Log10 => return self.floats(e, Rt::wr_log10, args),
            Pow => return self.floats(e, Rt::wr_pow, args),

            TimeNow => Rt::wr_time_now,
            TimeMono => Rt::wr_time_mono,
            Sleep => return self.floats(e, Rt::wr_sleep, args),
            ReadLine => Rt::wr_read_line,
            ReadFile => Rt::wr_read_file,
            WriteFile => Rt::wr_write_file,
            ReadBytes => Rt::wrk_read_bytes,
            WriteBytes => Rt::wrk_write_bytes,
            FileExists => Rt::wr_file_exists,
            RemoveFile => Rt::wr_remove_file,
            MakeDir => Rt::wr_make_dir,
            ListDir => Rt::wrk_list_dir,
            FileError => Rt::wr_file_error,
            Args => Rt::wrk_args,
            Env => Rt::wr_env,
            Entropy => Rt::wr_entropy,
            SiteSet => {
                let vals = self.reads(args);
                let site = Addr::sym(Rt::wr_site.sym(), 0);
                self.o.store_x(Kind::U32, site, vals[0].x[0], Mem::Global);
                self.release_all_holds(&vals);
                return self.nothing(ty);
            }
            SiteRaise => {
                let vals = self.reads(args);
                let list = self.pass_borrowed(&vals);
                self.o.b.call_unit(Rt::wr_site_raise.sym(), list);
                self.release_all_holds(&vals);
                return self.nothing(ty);
            }
            SiteOf => Rt::wr_site_of,
            SiteAt => Rt::wr_site_at,
            Exit => {
                let v = self.expr(&args[0]);
                let list = vec![self.o.arg(v.x[0])];
                self.o.b.call_unit(Rt::wr_exit.sym(), list);
                self.o.b.term(Term::Never);
                self.dead = true;
                return self.nothing(ty);
            }
            Panic => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                let text = self.bytes(v.x[0]);
                self.panic_at(text, loc);
                return self.nothing(ty);
            }
        };
        self.simple(e, f, args, &[])
    }

    fn pass_borrowed(&mut self, vals: &[Val]) -> Vec<Arg> {
        let mut args = vec![];
        for v in vals {
            for x in v.x.iter() {
                args.push(self.o.arg(*x));
            }
        }
        args
    }

    /// A function of the runtime on `f64`, whose result is converted to the type of the expression.
    fn floats(&mut self, e: &'a Expr, f: Rt, args: &'a [Expr]) -> Val {
        let vals = self.reads(args);
        let mut list = vec![];
        for v in &vals {
            let x = self.to_f64(v.x[0], v.ty);
            list.push(self.o.arg(x));
        }
        if !matches!(self.ty(e.ty), Type::Float(_)) {
            return self.c_call(f.sym(), list, e.ty);
        }
        let d = self.o.b.float();
        self.o.b.call(Callee::Sym(f.sym()), list, vec![d], false);
        let x = self.from_f64(d, e.ty);
        Val::plain(e.ty, x)
    }

    fn int_abs(&mut self, e: &'a Expr, a: &'a Expr) -> Val {
        let v = self.expr(a);
        let Type::Int(k) = *self.ty(a.ty) else { unreachable!() };
        let x = match v.x[0] {
            X::I(n) => X::I(super::expr::wrap(k, if k.signed() { n.wrapping_abs() } else { n })),
            x if !k.signed() => return Val { ty: e.ty, x: Xs::one(x), ..v },
            x => {
                let a = self.o.reg(x);
                let n = self.o.b.int();
                self.o.b.inst(Inst::Neg { w: W::W64, d: n, a });
                let d = self.o.b.int();
                let c = Cmp::Int { cc: Cc::Lt, w: W::W64, a, b: Opnd::I(0) };
                self.o.b.inst(Inst::Select { d, c, a: n, b: a });
                // The smallest number has no opposite.
                X::V(self.o.extend(super::expr::int_kind(k), d))
            }
        };
        Val::plain(e.ty, x)
    }

    pub fn ref_eq(&mut self, args: &'a [Expr]) -> Test {
        let vals = self.reads(args);
        let t = self.compare_values(Cc::Eq, vals[0].x[0], vals[1].x[0]);
        self.release_all_holds(&vals);
        t
    }

    // --------------------------------------------------------------- lists

    fn elem_size(&self, list: TypeId) -> u32 {
        let Type::List(e) = *self.ty(list) else { unreachable!("elements of {list:?}") };
        self.layout(e).size
    }

    fn push_element(&mut self, e: &Expr, list: &'a Expr, x: &'a Expr) -> Val {
        let vals = self.seq(&[(list, Mode::Read), (x, Mode::Own)], After::default());
        let l = self.layout(x.ty);
        let p = self.o.reg(vals[0].x[0]);
        let n = self.o.b.load(Kind::I64, Addr::v(p, 8), Mem::Head);
        let (full, next) = (self.o.b.cold_block(), self.o.b.block());
        let c = Cmp::Mem { cc: Cc::Eq, k: Kind::I64, a: Addr::v(p, 16), b: Opnd::V(n), mem: Mem::Head };
        self.o.b.inst(Inst::Exit { c, to: full });
        self.o.b.jump(next);
        self.o.b.begin(full);
        let args = vec![Arg::V(p), Arg::Int(l.size as i64)];
        self.o.b.call(Callee::Sym(Rt::wrk_list_grow.sym()), args, vec![], true);
        self.o.b.jump(next);
        self.o.b.begin(next);
        let data = self.o.b.load(Kind::I64, Addr::v(p, 24), Mem::Head);
        let a = self.scaled(data, X::V(n), l.size);
        let xs = self.take(&vals[1]);
        self.o.store(&l, a, &xs, Mem::Elem);
        let n = self.o.b.bin(IntOp::Add, W::W64, n, Opnd::I(1));
        self.o.b.store(Kind::I64, Addr::v(p, 8), Opnd::V(n), Mem::Head);
        self.done(e, &vals)
    }

    fn swap(&mut self, e: &'a Expr, args: &'a [Expr]) -> Val {
        let Type::List(elem) = *self.ty(args[0].ty) else { unreachable!() };
        let l = self.layout(elem);
        if l.leaves.len() > 4 {
            return self.simple(e, Rt::wrk_list_swap, args, &[Arg::Int(l.size as i64)]);
        }
        let vals = self.reads(args);
        let p = self.o.reg(vals[0].x[0]);
        let data = self.o.b.load(Kind::I64, Addr::v(p, 24), Mem::Head);
        let a = self.scaled(data, vals[1].x[0], l.size);
        let b = self.scaled(data, vals[2].x[0], l.size);
        let (x, y) = (self.o.load(&l, a, Mem::Elem), self.o.load(&l, b, Mem::Elem));
        self.o.store(&l, a, &y, Mem::Elem);
        self.o.store(&l, b, &x, Mem::Elem);
        self.done(e, &vals)
    }

    // ------------------------------------------------------ dicts and sets

    fn key_and_table(&mut self, args: &'a [Expr]) -> (Vec<Val>, bool) {
        let (Type::Dict(key, _) | Type::Set(key)) = self.ty(args[0].ty) else { unreachable!() };
        let sum = self.u.fx.key_effects(*key);
        let after = After { sum: Some(&sum), ..After::default() };
        let vals = self.seq(&[(&args[0], Mode::Read), (&args[1], Mode::Read)], after);
        (vals, self.u.fx.key_raises(*key))
    }

    fn dict_get(&mut self, e: &'a Expr, args: &'a [Expr]) -> Val {
        let (vals, raises) = self.key_and_table(args);
        let p = self.table_get(args[0].ty, vals[0].x[0], &vals[1]);
        if raises {
            self.check_raise();
        }
        // Without an entry, zeros are read.
        let Type::Dict(_, value) = *self.ty(args[0].ty) else { unreachable!() };
        let l = self.layout(value);
        let some = Cmp::Int { cc: Cc::Ne, w: W::W64, a: p, b: Opnd::I(0) };
        let none = self.o.reg(X::I(address(self.u.zeros(l.size))));
        let from = self.o.b.int();
        self.o.b.inst(Inst::Select { d: from, c: some, a: p, b: none });
        let mut x = self.o.load(&l, Addr::v(from, 0), Mem::Elem);
        if !self.u.t.is_ptr(e.ty) {
            let has = self.set(some);
            x = [has].into_iter().chain(x.iter().copied()).collect();
        }
        if l.leaves.iter().all(|l| l.count == Count::No) {
            self.release_all_holds(&vals);
            return Val::new(e.ty, x, Own::None);
        }
        // A borrowed reference to the value in the dict.
        let r = Val { slots: vec![value], ..Val::new(e.ty, x, Own::Borrowed) };
        self.with(r, &vals)
    }

    fn table_op(&mut self, e: &'a Expr, b: Builtin, args: &'a [Expr]) -> Val {
        let (vals, raises) = self.key_and_table(args);
        let (table, d) = (args[0].ty, vals[0].x[0]);
        let r = match b {
            Builtin::SetAdd => {
                let add = [Rt::wrk_add_i, Rt::wrk_add_f, Rt::wrk_add_s, Rt::wrk_add_u];
                self.table_call(add, table, d, &vals[1], vec![], None);
                None
            }
            Builtin::DictHas | Builtin::SetHas => Some(self.table_get(table, d, &vals[1])),
            _ => {
                let remove = [Rt::wrk_remove_i, Rt::wrk_remove_f, Rt::wrk_remove_s, Rt::wrk_remove_u];
                let r = self.o.b.int();
                self.table_call(remove, table, d, &vals[1], vec![r], None);
                Some(self.o.extend(Kind::U8, r))
            }
        };
        if raises {
            self.check_raise();
        }
        self.release_all_holds(&vals);
        match r {
            None => Val::new(e.ty, Xs::new(), Own::None),
            Some(p) if matches!(b, Builtin::DictHas | Builtin::SetHas) => {
                let x = self.set(Cmp::Int { cc: Cc::Ne, w: W::W64, a: p, b: Opnd::I(0) });
                Val::plain(e.ty, x)
            }
            Some(r) => Val::plain(e.ty, X::V(r)),
        }
    }
}
